//! Live Google Translate service (`translate.googleapis.com`, zero offline MB).
//! Runs on a short-lived thread per translation request; nothing runs at rest.

use crate::events::{AppEvent, EventSink};
use crate::services::http::{Client, MtaGuard};
use std::time::Duration;

const USER_AGENT: &str = concat!("HaloIsland/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(10);

/// 104 supported languages (`code`, `display_name`). Index 0 (`"auto"`) is valid for source only.
pub const LANGS: &[(&str, &str)] = &[
    ("auto", "Auto-detect"),
    ("en", "English"),
    ("ms", "Malay"),
    ("zh-CN", "Chinese (Simplified)"),
    ("zh-TW", "Chinese (Traditional)"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ar", "Arabic"),
    ("id", "Indonesian"),
    ("ta", "Tamil"),
    ("hi", "Hindi"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("tl", "Filipino"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("uk", "Ukrainian"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("el", "Greek"),
    ("he", "Hebrew"),
    ("fa", "Persian"),
    ("ur", "Urdu"),
    ("bn", "Bengali"),
    ("pa", "Punjabi"),
    ("gu", "Gujarati"),
    ("mr", "Marathi"),
    ("te", "Telugu"),
    ("kn", "Kannada"),
    ("ml", "Malayalam"),
    ("si", "Sinhala"),
    ("ne", "Nepali"),
    ("my", "Myanmar"),
    ("km", "Khmer"),
    ("lo", "Lao"),
    ("ka", "Georgian"),
    ("am", "Amharic"),
    ("sw", "Swahili"),
    ("zu", "Zulu"),
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("hy", "Armenian"),
    ("az", "Azerbaijani"),
    ("eu", "Basque"),
    ("be", "Belarusian"),
    ("bs", "Bosnian"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("ceb", "Cebuano"),
    ("hr", "Croatian"),
    ("eo", "Esperanto"),
    ("et", "Estonian"),
    ("gl", "Galician"),
    ("ht", "Haitian Creole"),
    ("ha", "Hausa"),
    ("haw", "Hawaiian"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("ig", "Igbo"),
    ("ga", "Irish"),
    ("jv", "Javanese"),
    ("kk", "Kazakh"),
    ("ku", "Kurdish"),
    ("ky", "Kyrgyz"),
    ("la", "Latin"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("lb", "Luxembourgish"),
    ("mk", "Macedonian"),
    ("mg", "Malagasy"),
    ("mt", "Maltese"),
    ("mi", "Maori"),
    ("mn", "Mongolian"),
    ("ps", "Pashto"),
    ("ro", "Romanian"),
    ("sm", "Samoan"),
    ("gd", "Scots Gaelic"),
    ("sr", "Serbian"),
    ("st", "Sesotho"),
    ("sn", "Shona"),
    ("sd", "Sindhi"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("su", "Sundanese"),
    ("tg", "Tajik"),
    ("tt", "Tatar"),
    ("tk", "Turkmen"),
    ("uz", "Uzbek"),
    ("cy", "Welsh"),
    ("xh", "Xhosa"),
    ("yi", "Yiddish"),
    ("yo", "Yoruba"),
];

pub fn lang_name(code: &str) -> &'static str {
    LANGS
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map(|(_, n)| *n)
        .unwrap_or("Language")
}

pub fn translate_async(req_id: u64, text: String, sl: String, tl: String, sink: EventSink) {
    let s = sink.clone();
    let spawned = std::thread::Builder::new().name("halo-translate".into()).spawn(move || {
        let _com = MtaGuard::new();
        let res = translate_blocking(&text, &sl, &tl);
        s.send(AppEvent::Translated { req_id, result: res });
    });
    if spawned.is_err() {
        sink.send(AppEvent::Translated { req_id, result: Err("Could not start translation".into()) });
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn translate_blocking(text: &str, sl: &str, tl: &str) -> Result<(String, Option<String>), String> {
    let q = text.trim();
    if q.is_empty() {
        return Ok((String::new(), None));
    }
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl={}&tl={}&dt=t&q={}",
        url_encode(sl),
        url_encode(tl),
        url_encode(q)
    );
    let client = Client::uncompressed(USER_AGENT).map_err(|_| "Network unavailable".to_string())?;
    let resp = client.get(&url, TIMEOUT).map_err(|_| "Translation request failed".to_string())?;
    if resp.status != 200 {
        return Err(format!("HTTP {}", resp.status));
    }
    parse_gtx(&resp.body).ok_or_else(|| "Unexpected response".to_string())
}

/// Parses `[[["Halo","Hello",null,null,10]],null,"en",...]`.
pub fn parse_gtx(body: &str) -> Option<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let sentences = v.get(0)?.as_array()?;
    let mut out = String::new();
    for seg in sentences {
        if let Some(piece) = seg.get(0).and_then(|x| x.as_str()) {
            out.push_str(piece);
        }
    }
    let detected = v.get(2).and_then(|x| x.as_str()).map(|s| s.to_string());
    Some((out, detected))
}
