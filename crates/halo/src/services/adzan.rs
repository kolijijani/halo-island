//! Plays the Prayer times add-on's adzan (`adzan.m4a`) with WinRT's
//! `MediaPlayer`. Its automatic media controls are switched off, so the
//! adzan never shows up as a playing song: not in Windows' volume flyout,
//! and not on Halo Island's own Music page.
//!
//! One adzan at a time; a new one replaces it. `AppEvent::AdzanEnded` comes
//! when it finishes or fails, from a thread-pool thread.

use crate::events::{AppEvent, EventSink};
use std::path::Path;
use windows::core::HSTRING;
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Media::Core::MediaSource;
use windows::Media::Playback::MediaPlayer;

#[derive(Default)]
pub struct AdzanPlayer {
    player: Option<MediaPlayer>,
}

impl AdzanPlayer {
    /// Start the recording at `path`. An error means nothing plays (the
    /// caller plays the tone instead).
    pub fn play(&mut self, path: &Path, volume: f64, sink: &EventSink) -> Result<(), String> {
        self.stop();
        let uri = Uri::CreateUri(&HSTRING::from(file_uri(path))).map_err(|e| format!("bad path ({e})"))?;
        let player = MediaPlayer::new().map_err(|e| format!("no media player ({e})"))?;
        // No media session: the adzan isn't a song.
        if let Ok(cm) = player.CommandManager() {
            let _ = cm.SetIsEnabled(false);
        }
        let _ = player.SetVolume(volume.clamp(0.0, 1.0));
        let source = MediaSource::CreateFromUri(&uri).map_err(|e| format!("can't open the recording ({e})"))?;
        player.SetSource(&source).map_err(|e| format!("can't open the recording ({e})"))?;
        let ended = sink.clone();
        let _ = player.MediaEnded(&TypedEventHandler::new(move |_, _| {
            ended.send(AppEvent::AdzanEnded);
            Ok(())
        }));
        let failed = sink.clone();
        let _ = player.MediaFailed(&TypedEventHandler::new(move |_, _| {
            crate::pwarn!("adzan: playback failed");
            failed.send(AppEvent::AdzanEnded);
            Ok(())
        }));
        player.Play().map_err(|e| format!("can't play ({e})"))?;
        self.player = Some(player);
        Ok(())
    }

    /// Adjust volume while playing (e.g. from the Prayer volume slider).
    #[allow(dead_code)]
    pub fn set_volume(&self, volume: f64) {
        if let Some(p) = &self.player {
            let _ = p.SetVolume(volume.clamp(0.0, 1.0));
        }
    }

    /// Smoothly fade out over `duration_ms` (e.g. 300 ms on island hover) then
    /// pause and close. Runs only for the fade window; nothing stays alive at rest.
    pub fn fade_out_stop(&mut self, duration_ms: u64) {
        let Some(p) = self.player.take() else { return };
        if duration_ms == 0 {
            let _ = p.Pause();
            let _ = p.Close();
            return;
        }
        let start_vol = p.Volume().unwrap_or(1.0).clamp(0.0, 1.0);
        std::thread::spawn(move || {
            let steps: u64 = 15;
            let step_ms = (duration_ms / steps).max(1);
            for i in 1..=steps {
                let frac = 1.0 - (i as f64 / steps as f64);
                let _ = p.SetVolume((start_vol * frac).max(0.0));
                std::thread::sleep(std::time::Duration::from_millis(step_ms));
            }
            let _ = p.Pause();
            let _ = p.Close();
        });
    }

    /// Stop it now (Stop in the notice, the add-on switched off), or forget a
    /// player that finished.
    pub fn stop(&mut self) {
        if let Some(p) = self.player.take() {
            let _ = p.Pause();
            let _ = p.Close();
        }
    }
}

/// `C:\Users\A B\x.m4a` -> `file:///C:/Users/A%20B/x.m4a` (Halo's voice too).
pub(crate) fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    let parts: Vec<String> = text
        .split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(i, s)| if i == 0 && s.ends_with(':') { s.to_string() } else { halo_core::urlenc::encode(s) })
        .collect();
    format!("file:///{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_keep_the_drive_and_encode_the_rest() {
        assert_eq!(
            file_uri(Path::new(r"C:\Users\Luca Cada\AppData\Local\Halo\addons\sholat\addon-sholat-1\adzan.m4a")),
            "file:///C:/Users/Luca%20Cada/AppData/Local/Halo/addons/sholat/addon-sholat-1/adzan.m4a"
        );
        assert_eq!(file_uri(Path::new(r"D:\Müzik\a.m4a")), "file:///D:/M%C3%BCzik/a.m4a");
    }
}
