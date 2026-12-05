//! PC-to-PC LAN Beam: on-demand peer discovery and direct TCP transfer of
//! clipboard text or Shelf files between two PCs running Halo Island on the
//! same Wi-Fi/LAN.
//!
//! Zero idle cost: nothing runs at startup. Discovery and the TCP listener
//! start only when the user opens the Beam panel in Shelf, and stop as soon
//! as the panel closes.

use crate::events::{AppEvent, EventSink};
use crate::state::{BeamKind, BeamOffer, BeamPeer};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DISCOVERY_PORT: u16 = 53531;
const BEACON_PREFIX: &str = "HALO-BEAM-1";
const BEACON_INTERVAL: Duration = Duration::from_millis(1800);
const PEER_TTL: Duration = Duration::from_secs(6);
const MAX_TEXT_BYTES: usize = 1024 * 1024; // 1 MB
const MAX_FILES: usize = 64;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GB
const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub enum BeamEvent {
    Peers(Vec<BeamPeer>),
    Offer(BeamOffer),
    OfferCancelled(u64),
    Progress(String),
    ReceivedText { from: String, text: String },
    ReceivedFiles { from: String, paths: Vec<String> },
    Sent { to: String, summary: String },
    Error(String),
}

type AnswerSlot = Arc<(Mutex<Option<bool>>, Condvar)>;

pub struct LanBeam {
    pc_name: String,
    lan_ip: Ipv4Addr,
    tcp_port: u16,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<u64, AnswerSlot>>>,
    sink: EventSink,
}

impl LanBeam {
    /// Start LAN discovery + TCP receiver on demand.
    pub fn start(sink: EventSink, inbox: PathBuf) -> Result<Self, String> {
        let lan_ip = crate::services::phonedrop::lan_ipv4()
            .ok_or_else(|| "This PC isn't on a Wi-Fi or wired network.".to_string())?;
        let pc_name = sanitize_field(&crate::services::phonedrop::pc_name());
        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
            .map_err(|e| format!("Couldn't open a network port ({e})."))?;
        let tcp_port = listener
            .local_addr()
            .map_err(|e| format!("Couldn't read local port ({e})."))?
            .port();

        let stop = Arc::new(AtomicBool::new(false));
        let pending: Arc<Mutex<HashMap<u64, AnswerSlot>>> = Arc::new(Mutex::new(HashMap::new()));

        // Thread 1: UDP discovery beacon + listener (stops when `stop` is set).
        {
            let stop = stop.clone();
            let sink = sink.clone();
            let pc_name = pc_name.clone();
            let _ = std::thread::Builder::new().name("halo-beam-udp".into()).spawn(move || {
                discovery_loop(lan_ip, tcp_port, pc_name, stop, sink);
            });
        }

        // Thread 2: blocking TCP accept loop (woken via localhost connect on stop).
        {
            let stop = stop.clone();
            let sink = sink.clone();
            let pending = pending.clone();
            let _ = std::thread::Builder::new().name("halo-beam-tcp".into()).spawn(move || {
                accept_loop(listener, inbox, stop, pending, sink);
            });
        }

        crate::pinfo!("lan beam: listening on {lan_ip}:{tcp_port} as {pc_name}");
        Ok(Self { pc_name, lan_ip, tcp_port, stop, pending, sink })
    }

    pub fn pc_name(&self) -> &str {
        &self.pc_name
    }

    pub fn ip_string(&self) -> String {
        self.lan_ip.to_string()
    }

    /// Answer a pending incoming offer.
    pub fn answer(&self, id: u64, accept: bool) {
        if let Ok(mut map) = self.pending.lock() {
            if let Some(slot) = map.remove(&id) {
                let (lock, cv) = &*slot;
                if let Ok(mut val) = lock.lock() {
                    *val = Some(accept);
                    cv.notify_all();
                }
            }
        }
    }

    /// Send clipboard text to a peer on a short-lived worker thread.
    pub fn send_text(&self, ip: String, port: u16, peer_name: String, text: String) {
        let from = self.pc_name.clone();
        let sink = self.sink.clone();
        let _ = std::thread::Builder::new().name("halo-beam-send".into()).spawn(move || {
            if let Err(e) = send_text_sync(&ip, port, &peer_name, &from, &text, &sink) {
                sink.send(AppEvent::Beam(BeamEvent::Error(e)));
            }
        });
    }

    /// Send Shelf files to a peer on a short-lived worker thread.
    pub fn send_files(&self, ip: String, port: u16, peer_name: String, paths: Vec<PathBuf>) {
        let from = self.pc_name.clone();
        let sink = self.sink.clone();
        let _ = std::thread::Builder::new().name("halo-beam-send".into()).spawn(move || {
            if let Err(e) = send_files_sync(&ip, port, &peer_name, &from, &paths, &sink) {
                sink.send(AppEvent::Beam(BeamEvent::Error(e)));
            }
        });
    }

    pub fn stop(&self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake any pending incoming offers so their threads exit immediately.
        if let Ok(mut map) = self.pending.lock() {
            for (_, slot) in map.drain() {
                let (lock, cv) = &*slot;
                if let Ok(mut val) = lock.lock() {
                    *val = Some(false);
                    cv.notify_all();
                }
            }
        }
        // Wake the blocking TCP accept() call without polling.
        let _ = TcpStream::connect_timeout(
            &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.tcp_port),
            Duration::from_millis(200),
        );
        crate::pinfo!("lan beam: stopped");
    }
}

impl Drop for LanBeam {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------- discovery

fn discovery_loop(lan_ip: Ipv4Addr, tcp_port: u16, pc_name: String, stop: Arc<AtomicBool>, sink: EventSink) {
    let sock = match UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DISCOVERY_PORT)) {
        Ok(s) => s,
        Err(_) => match UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)) {
            Ok(s) => s,
            Err(e) => {
                crate::pwarn!("lan beam: udp bind failed ({e})");
                return;
            }
        },
    };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));

    let beacon = format!("{BEACON_PREFIX}|{pc_name}|{tcp_port}");
    let oct = lan_ip.octets();
    let subnet_bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(oct[0], oct[1], oct[2], 255)), DISCOVERY_PORT);
    let global_bcast = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DISCOVERY_PORT);

    let mut peers: HashMap<(String, u16), (String, Instant)> = HashMap::new();
    let mut last_sent: Vec<BeamPeer> = Vec::new();
    let mut last_beacon = Instant::now() - BEACON_INTERVAL;
    let mut buf = [0u8; 512];

    while !stop.load(Ordering::Relaxed) {
        if last_beacon.elapsed() >= BEACON_INTERVAL {
            let _ = sock.send_to(beacon.as_bytes(), global_bcast);
            if subnet_bcast != global_bcast {
                let _ = sock.send_to(beacon.as_bytes(), subnet_bcast);
            }
            last_beacon = Instant::now();
        }

        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if let Ok(msg) = std::str::from_utf8(&buf[..n]) {
                if let Some((name, port)) = parse_beacon(msg) {
                    let ip_str = src.ip().to_string();
                    let is_self = src.ip() == IpAddr::V4(lan_ip) && port == tcp_port;
                    if !is_self {
                        peers.insert((ip_str, port), (name, Instant::now()));
                    }
                }
            }
        }

        let now = Instant::now();
        peers.retain(|_, (_, seen)| now.duration_since(*seen) <= PEER_TTL);

        let mut list: Vec<BeamPeer> = peers
            .iter()
            .map(|((ip, port), (name, _))| BeamPeer { name: name.clone(), ip: ip.clone(), port: *port })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then(a.ip.cmp(&b.ip)).then(a.port.cmp(&b.port)));
        if list != last_sent {
            last_sent = list.clone();
            sink.send(AppEvent::Beam(BeamEvent::Peers(list)));
        }
    }
}

fn parse_beacon(msg: &str) -> Option<(String, u16)> {
    let mut parts = msg.trim().split('|');
    if parts.next()? != BEACON_PREFIX {
        return None;
    }
    let name = parts.next()?.trim();
    let port: u16 = parts.next()?.trim().parse().ok()?;
    if name.is_empty() || port == 0 {
        return None;
    }
    Some((name.to_string(), port))
}

// ---------------------------------------------------------------- receiver

static NEXT_OFFER_ID: AtomicU64 = AtomicU64::new(1);

fn accept_loop(
    listener: TcpListener,
    inbox: PathBuf,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<u64, AnswerSlot>>>,
    sink: EventSink,
) {
    for conn in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(stream) = conn else { continue };
        let inbox = inbox.clone();
        let stop = stop.clone();
        let pending = pending.clone();
        let sink = sink.clone();
        let _ = std::thread::Builder::new().name("halo-beam-rx".into()).spawn(move || {
            handle_incoming(stream, &inbox, &stop, &pending, &sink);
        });
    }
}

fn handle_incoming(
    stream: TcpStream,
    inbox: &Path,
    stop: &AtomicBool,
    pending: &Mutex<HashMap<u64, AnswerSlot>>,
    sink: &EventSink,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let Ok(mut writer) = stream.try_clone() else { return };
    let mut reader = BufReader::new(stream);

    let mut header = String::new();
    if read_line_capped(&mut reader, &mut header, 1024).is_err() {
        return;
    }
    let Some((kind, from, label, bytes, count)) = parse_offer_header(&header) else {
        return;
    };

    let id = NEXT_OFFER_ID.fetch_add(1, Ordering::Relaxed);
    let slot: AnswerSlot = Arc::new((Mutex::new(None), Condvar::new()));
    if let Ok(mut map) = pending.lock() {
        map.insert(id, slot.clone());
    }
    sink.send(AppEvent::Beam(BeamEvent::Offer(BeamOffer {
        id,
        from: from.clone(),
        kind,
        label,
        bytes,
        count,
    })));

    let accepted = wait_for_answer(&slot, Duration::from_secs(60));
    if let Ok(mut map) = pending.lock() {
        map.remove(&id);
    }
    if !accepted || stop.load(Ordering::Relaxed) {
        let _ = writer.write_all(b"NO\n");
        let _ = writer.flush();
        sink.send(AppEvent::Beam(BeamEvent::OfferCancelled(id)));
        return;
    }

    if writer.write_all(b"OK\n").is_err() || writer.flush().is_err() {
        return;
    }
    sink.send(AppEvent::Beam(BeamEvent::Progress(format!("Receiving from {from}…"))));

    match kind {
        BeamKind::Text => {
            let mut len_line = String::new();
            if read_line_capped(&mut reader, &mut len_line, 64).is_err() {
                sink.send(AppEvent::Beam(BeamEvent::Error("Transfer interrupted.".into())));
                return;
            }
            let Ok(len) = len_line.trim().parse::<usize>() else { return };
            if len > MAX_TEXT_BYTES {
                sink.send(AppEvent::Beam(BeamEvent::Error("Text too large (>1 MB).".into())));
                return;
            }
            let mut buf = vec![0u8; len];
            if reader.read_exact(&mut buf).is_err() {
                sink.send(AppEvent::Beam(BeamEvent::Error("Transfer interrupted.".into())));
                return;
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            let _ = writer.write_all(b"DONE\n");
            let _ = writer.flush();
            sink.send(AppEvent::Beam(BeamEvent::ReceivedText { from, text }));
        }
        BeamKind::Files => {
            if count == 0 || count > MAX_FILES {
                sink.send(AppEvent::Beam(BeamEvent::Error("Too many files in one transfer.".into())));
                return;
            }
            if let Err(e) = std::fs::create_dir_all(inbox) {
                sink.send(AppEvent::Beam(BeamEvent::Error(format!("Couldn't create inbox ({e})."))));
                return;
            }
            let mut saved = Vec::with_capacity(count);
            let mut buf = vec![0u8; CHUNK_SIZE];
            for _ in 0..count {
                let mut name_line = String::new();
                let mut len_line = String::new();
                if read_line_capped(&mut reader, &mut name_line, 512).is_err()
                    || read_line_capped(&mut reader, &mut len_line, 64).is_err()
                {
                    sink.send(AppEvent::Beam(BeamEvent::Error("File transfer interrupted.".into())));
                    return;
                }
                let clean = sanitize_filename(name_line.trim());
                let Ok(file_len) = len_line.trim().parse::<u64>() else {
                    sink.send(AppEvent::Beam(BeamEvent::Error("Invalid file size.".into())));
                    return;
                };
                if file_len > MAX_FILE_BYTES {
                    sink.send(AppEvent::Beam(BeamEvent::Error("File too large (>2 GB).".into())));
                    return;
                }
                let dest = unique_path(inbox, &clean);
                let Ok(mut out) = File::create(&dest) else {
                    sink.send(AppEvent::Beam(BeamEvent::Error(format!("Couldn't save {clean}."))));
                    return;
                };
                let mut left = file_len;
                while left > 0 {
                    let want = (left as usize).min(buf.len());
                    match reader.read(&mut buf[..want]) {
                        Ok(0) | Err(_) => {
                            let _ = std::fs::remove_file(&dest);
                            sink.send(AppEvent::Beam(BeamEvent::Error("File transfer interrupted.".into())));
                            return;
                        }
                        Ok(n) => {
                            if out.write_all(&buf[..n]).is_err() {
                                let _ = std::fs::remove_file(&dest);
                                sink.send(AppEvent::Beam(BeamEvent::Error("Disk write failed.".into())));
                                return;
                            }
                            left -= n as u64;
                        }
                    }
                }
                saved.push(dest.to_string_lossy().into_owned());
            }
            let _ = writer.write_all(b"DONE\n");
            let _ = writer.flush();
            sink.send(AppEvent::Beam(BeamEvent::ReceivedFiles { from, paths: saved }));
        }
    }
}

fn wait_for_answer(slot: &AnswerSlot, timeout: Duration) -> bool {
    let (lock, cv) = &**slot;
    let Ok(mut guard) = lock.lock() else { return false };
    let deadline = Instant::now() + timeout;
    while guard.is_none() {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let Ok((g, res)) = cv.wait_timeout(guard, rem) else {
            return false;
        };
        guard = g;
        if res.timed_out() {
            break;
        }
    }
    guard.unwrap_or(false)
}

fn parse_offer_header(line: &str) -> Option<(BeamKind, String, String, u64, usize)> {
    let mut parts = line.trim().split('|');
    if parts.next()? != "OFFER" {
        return None;
    }
    let kind = match parts.next()? {
        "TEXT" => BeamKind::Text,
        "FILES" => BeamKind::Files,
        _ => return None,
    };
    let from = parts.next()?.trim().to_string();
    let label = parts.next()?.trim().to_string();
    let bytes: u64 = parts.next()?.trim().parse().ok()?;
    let count: usize = parts.next()?.trim().parse().ok()?;
    if from.is_empty() {
        return None;
    }
    Some((kind, from, label, bytes, count))
}

// ---------------------------------------------------------------- sender

fn send_text_sync(
    ip: &str,
    port: u16,
    peer_name: &str,
    from: &str,
    text: &str,
    sink: &EventSink,
) -> Result<(), String> {
    if text.is_empty() {
        return Err("Clipboard is empty.".into());
    }
    let bytes = text.as_bytes();
    if bytes.len() > MAX_TEXT_BYTES {
        return Err("Clipboard text is larger than 1 MB.".into());
    }
    let addr: SocketAddr = format!("{ip}:{port}")
        .parse()
        .map_err(|_| "Invalid peer address.".to_string())?;
    sink.send(AppEvent::Beam(BeamEvent::Progress(format!("Waiting for {peer_name}…"))));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|_| format!("Couldn't reach {peer_name}."))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(65)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut writer = stream.try_clone().map_err(|e| format!("Socket error ({e})."))?;
    let mut reader = BufReader::new(stream);

    let preview: String = sanitize_field(text).chars().take(36).collect();
    let offer = format!("OFFER|TEXT|{}|{}|{}|1\n", sanitize_field(from), preview, bytes.len());
    writer.write_all(offer.as_bytes()).map_err(|_| "Connection lost.".to_string())?;
    writer.flush().map_err(|_| "Connection lost.".to_string())?;

    let mut reply = String::new();
    read_line_capped(&mut reader, &mut reply, 64).map_err(|_| format!("{peer_name} closed the connection."))?;
    if reply.trim() != "OK" {
        return Err(format!("{peer_name} declined."));
    }

    sink.send(AppEvent::Beam(BeamEvent::Progress(format!("Sending to {peer_name}…"))));
    writer
        .write_all(format!("{}\n", bytes.len()).as_bytes())
        .and_then(|_| writer.write_all(bytes))
        .and_then(|_| writer.flush())
        .map_err(|_| "Send failed.".to_string())?;

    let mut done = String::new();
    let _ = read_line_capped(&mut reader, &mut done, 64);
    sink.send(AppEvent::Beam(BeamEvent::Sent {
        to: peer_name.to_string(),
        summary: "clipboard text".into(),
    }));
    Ok(())
}

fn send_files_sync(
    ip: &str,
    port: u16,
    peer_name: &str,
    from: &str,
    paths: &[PathBuf],
    sink: &EventSink,
) -> Result<(), String> {
    let mut files: Vec<(PathBuf, String, u64)> = Vec::new();
    let mut total: u64 = 0;
    for p in paths.iter().take(MAX_FILES) {
        let Ok(meta) = std::fs::metadata(p) else { continue };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        if len > MAX_FILE_BYTES {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        total = total.saturating_add(len);
        files.push((p.clone(), sanitize_filename(&name), len));
    }
    if files.is_empty() {
        return Err("No files on Shelf to send (folders aren't supported).".into());
    }

    let addr: SocketAddr = format!("{ip}:{port}")
        .parse()
        .map_err(|_| "Invalid peer address.".to_string())?;
    sink.send(AppEvent::Beam(BeamEvent::Progress(format!("Waiting for {peer_name}…"))));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|_| format!("Couldn't reach {peer_name}."))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(65)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let mut writer = stream.try_clone().map_err(|e| format!("Socket error ({e})."))?;
    let mut reader = BufReader::new(stream);

    let label = if files.len() == 1 {
        sanitize_field(&files[0].1)
    } else {
        format!("{} files", files.len())
    };
    let offer = format!("OFFER|FILES|{}|{}|{}|{}\n", sanitize_field(from), label, total, files.len());
    writer.write_all(offer.as_bytes()).map_err(|_| "Connection lost.".to_string())?;
    writer.flush().map_err(|_| "Connection lost.".to_string())?;

    let mut reply = String::new();
    read_line_capped(&mut reader, &mut reply, 64).map_err(|_| format!("{peer_name} closed the connection."))?;
    if reply.trim() != "OK" {
        return Err(format!("{peer_name} declined."));
    }

    sink.send(AppEvent::Beam(BeamEvent::Progress(format!("Sending {label} to {peer_name}…"))));
    let mut buf = vec![0u8; CHUNK_SIZE];
    for (path, name, len) in &files {
        let mut f = File::open(path).map_err(|_| format!("Couldn't read {name}."))?;
        writer
            .write_all(format!("{name}\n{len}\n").as_bytes())
            .map_err(|_| "Send interrupted.".to_string())?;
        let mut left = *len;
        while left > 0 {
            let want = (left as usize).min(buf.len());
            let n = f.read(&mut buf[..want]).map_err(|_| format!("Read error on {name}."))?;
            if n == 0 {
                return Err(format!("Unexpected EOF on {name}."));
            }
            writer.write_all(&buf[..n]).map_err(|_| "Send interrupted.".to_string())?;
            left -= n as u64;
        }
    }
    writer.flush().map_err(|_| "Send interrupted.".to_string())?;

    let mut done = String::new();
    let _ = read_line_capped(&mut reader, &mut done, 64);
    sink.send(AppEvent::Beam(BeamEvent::Sent {
        to: peer_name.to_string(),
        summary: label,
    }));
    Ok(())
}

// ---------------------------------------------------------------- helpers

fn read_line_capped<R: BufRead>(reader: &mut R, out: &mut String, max: usize) -> std::io::Result<()> {
    out.clear();
    let mut total = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"));
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.map(|i| i + 1).unwrap_or(available.len());
        if total + take > max {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "line too long"));
        }
        out.push_str(&String::from_utf8_lossy(&available[..take]));
        total += take;
        reader.consume(take);
        if newline.is_some() {
            return Ok(());
        }
    }
}

fn sanitize_field(s: &str) -> String {
    s.chars()
        .map(|c| if c == '|' || c == '\r' || c == '\n' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\x1f' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "beam-file".into() } else { trimmed.to_string() }
}

fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let first = dir.join(filename);
    if !first.exists() {
        return first;
    }
    let p = Path::new(filename);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    for i in 1..1000 {
        let cand = match ext {
            Some(e) => dir.join(format!("{stem} ({i}).{e}")),
            None => dir.join(format!("{stem} ({i})")),
        };
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}-copy"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_roundtrip() {
        assert_eq!(parse_beacon("HALO-BEAM-1|MY-PC|54321"), Some(("MY-PC".into(), 54321)));
        assert_eq!(parse_beacon("OTHER|MY-PC|54321"), None);
        assert_eq!(parse_beacon("HALO-BEAM-1||54321"), None);
        assert_eq!(parse_beacon("HALO-BEAM-1|MY-PC|0"), None);
    }

    #[test]
    fn offer_header_parses() {
        let got = parse_offer_header("OFFER|FILES|LAPTOP|2 files|4096|2\n");
        assert_eq!(got, Some((BeamKind::Files, "LAPTOP".into(), "2 files".into(), 4096, 2)));
        assert_eq!(parse_offer_header("OFFER|BAD|A|B|1|1"), None);
    }

    #[test]
    fn filename_sanitizes_traversal() {
        assert_eq!(sanitize_filename("../../evil:name?.txt"), "evil_name_.txt");
        assert_eq!(sanitize_filename("..."), "beam-file");
    }
}
