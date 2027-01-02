mod clipboard;
mod clipboard_image;
mod edge;
mod inject;
mod transport;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time;

use styx_proto::Event;

use inject::{Edge, Injector};
use transport::ReceiverTransport;

#[derive(Parser)]
#[command(name = "styx-receiver", about = "Styx software KVM receiver", version)]
struct Cli {
    #[arg(short, long, default_value = "~/.config/styx/config.toml")]
    config: String,
}

#[derive(Deserialize)]
struct Config {
    receiver: ReceiverConfig,
}

#[derive(Deserialize)]
struct ReceiverConfig {
    /// Single host to bind to (backward-compatible). If set, merged
    /// with `listen_hosts` when building the final bind list. The
    /// receiver refuses to start if neither `listen_host` nor
    /// `listen_hosts` is configured.
    #[serde(default)]
    listen_host: Option<String>,
    /// List of hosts to bind to. Each is tried independently; the
    /// receiver binds to every IP that resolves to a live local
    /// interface and ignores the rest with a warning. Use this to
    /// reserve multiple home-network IPs (ethernet + wifi) while
    /// refusing to start on public networks where those IPs do not
    /// exist.
    #[serde(default)]
    listen_hosts: Vec<String>,
    /// List of peer IP addresses permitted to connect. An empty list
    /// disables the allowlist and every TCP connection that reaches a
    /// bound port is accepted (legacy/default behaviour). When the
    /// list is non-empty, connections from any peer not in the list
    /// are closed immediately with a log line, before any bytes are
    /// read. Use this alongside `listen_hosts` to defend against both
    /// network-level exposure (listen_hosts) and LAN-local hostile
    /// peers on networks where the receiver does bind (allowed_senders).
    #[serde(default)]
    allowed_senders: Vec<String>,
    listen_port: u16,
    #[serde(default = "default_return_edge")]
    return_edge: String,
    #[serde(default)]
    swap_alt_cmd: bool,
}

fn default_return_edge() -> String {
    "right".to_string()
}

fn parse_edge(s: &str) -> Result<Edge, String> {
    match s.to_lowercase().as_str() {
        "left" => Ok(Edge::Left),
        "right" => Ok(Edge::Right),
        "top" => Ok(Edge::Top),
        "bottom" => Ok(Edge::Bottom),
        _ => Err(format!("invalid edge: '{}' (expected left/right/top/bottom)", s)),
    }
}

fn expand_path(path: &str) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return std::path::PathBuf::from(home).join(rest);
        }
        #[cfg(unix)]
        unsafe {
            let uid = libc::getuid();
            let pw = libc::getpwuid(uid);
            if !pw.is_null() {
                let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
                if let Ok(s) = dir.to_str() {
                    return std::path::PathBuf::from(s).join(rest);
                }
            }
        }
    }
    std::path::PathBuf::from(path)
}

fn load_config(path: &str) -> Result<Config, Box<dyn std::error::Error>> {
    let path = expand_path(path);
    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read config at {}: {e}", path.display()))?;
    let config: Config = toml::from_str(&contents)?;
    Ok(config)
}

/// No data for this long means the connection is dead.
const RECV_TIMEOUT: Duration = Duration::from_secs(15);

/// Hard cap on the launchd-managed stderr log. If the receiver restarts
/// while the file is larger than this, it gets truncated before the new
/// process writes anything. Prevents runaway growth when the receiver
/// is stuck in a respawn loop on networks where none of `listen_hosts`
/// bind. 10 MiB is plenty of recent history for troubleshooting without
/// accumulating hundreds of MiB across weeks of travel.
const MAX_LOG_SIZE: u64 = 10 * 1024 * 1024;

/// Matches `StandardErrorPath` in `dist/macos/styx-receiver.plist`.
/// Hard-coded because launchd does not expose this to the child process.
const STDERR_LOG_PATH: &str = "/tmp/styx-receiver.stderr.log";

/// Check the launchd-managed stderr log and, if it is larger than
/// `MAX_LOG_SIZE`, truncate it and rebind stderr (fd 2) to a fresh
/// write handle. The rebind matters: launchd has already dup'd its
/// own open file descriptor onto our stderr, and that descriptor
/// carries an offset that would cause subsequent writes to land
/// past the truncation point, leaving a sparse gap. Opening the
/// file ourselves and `dup2`-ing over fd 2 gives us a fresh offset
/// so the new log is written contiguously from byte zero.
///
/// Best-effort: any failure (missing file, permission error) leaves
/// launchd's original redirect in place and logging continues to
/// work normally.
fn cap_stderr_log() {
    let truncate = match std::fs::metadata(STDERR_LOG_PATH) {
        Ok(meta) => meta.len() > MAX_LOG_SIZE,
        Err(_) => false,
    };

    let file = if truncate {
        std::fs::File::create(STDERR_LOG_PATH).ok()
    } else {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(STDERR_LOG_PATH)
            .ok()
    };

    if let Some(f) = file {
        use std::os::unix::io::AsRawFd;
        // SAFETY: dup2 operates on two valid file descriptors; fd 2
        // (stderr) is always valid in a process, and f.as_raw_fd()
        // is valid for the lifetime of `f`.
        unsafe {
            libc::dup2(f.as_raw_fd(), 2);
        }
        // Leak `f` so Rust does not close the fd we just installed
        // as stderr.
        std::mem::forget(f);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    cap_stderr_log();
    env_logger::init();

    // Check Accessibility permission early so it's obvious in the logs.
    let trusted = unsafe {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn AXIsProcessTrusted() -> bool;
        }
        AXIsProcessTrusted()
    };
    if trusted {
        log::info!("accessibility: granted");
    } else {
        log::error!("accessibility: NOT GRANTED -- input injection will silently fail");
        log::error!("grant permission to Styx Receiver.app in System Settings > Privacy & Security > Accessibility");
    }

    let cli = Cli::parse();
    let config = load_config(&cli.config)?;
    let return_edge = parse_edge(&config.receiver.return_edge)?;

    // Assemble the final bind list: listen_hosts takes precedence but
    // listen_host is kept for backward compat with 0.4.x configs. At
    // least one must be set.
    let mut bind_hosts: Vec<String> = config.receiver.listen_hosts.clone();
    if let Some(h) = &config.receiver.listen_host {
        if !bind_hosts.iter().any(|x| x == h) {
            bind_hosts.push(h.clone());
        }
    }
    if bind_hosts.is_empty() {
        return Err("receiver config: at least one of listen_host or listen_hosts must be set".into());
    }

    // Bind every host we can; warn on the rest. If nothing binds we
    // exit cleanly -- that is the intended behaviour on networks
    // without any of the configured home IPs (e.g. public wifi), so
    // the receiver is not reachable when it should not be.
    let port = config.receiver.listen_port;
    let mut listeners: Vec<TcpListener> = Vec::new();
    for host in &bind_hosts {
        let addr: SocketAddr = match format!("{host}:{port}").parse() {
            Ok(a) => a,
            Err(e) => {
                log::warn!("invalid listen host '{host}:{port}': {e}");
                continue;
            }
        };
        match TcpListener::bind(addr).await {
            Ok(l) => {
                log::info!("listening on {addr}");
                listeners.push(l);
            }
            Err(e) => log::warn!("failed to bind {addr}: {e}"),
        }
    }
    if listeners.is_empty() {
        return Err(format!(
            "no configured listen hosts bound successfully ({} attempted); receiver not reachable on this network",
            bind_hosts.len(),
        )
        .into());
    }

    // Pre-parse allowed_senders into IpAddr values once at startup so
    // the accept tasks do string parsing zero times per connection.
    // Invalid entries produce a startup warning and are dropped.
    let allowed_senders: Vec<std::net::IpAddr> = config
        .receiver
        .allowed_senders
        .iter()
        .filter_map(|s| match s.parse::<std::net::IpAddr>() {
            Ok(ip) => Some(ip),
            Err(e) => {
                log::warn!("invalid allowed_senders entry '{s}': {e}; ignoring");
                None
            }
        })
        .collect();
    if allowed_senders.is_empty() && !config.receiver.allowed_senders.is_empty() {
        return Err(
            "allowed_senders is set but no entry parsed as a valid IP address; \
             refusing to start rather than accepting every peer"
                .into(),
        );
    }
    if !allowed_senders.is_empty() {
        log::info!(
            "sender allowlist active: {} peer(s) permitted",
            allowed_senders.len(),
        );
    } else {
        log::info!("sender allowlist not configured; any peer that reaches a bound port will be accepted");
    }

    // Fan all per-listener accept() loops into a single mpsc channel
    // so the main loop can wait on connections from any of them
    // uniformly. Capacity 4 is a small cushion for multiple listeners
    // producing connections simultaneously; main drains quickly so
    // this rarely fills.
    let (accept_tx, mut accept_rx) =
        tokio::sync::mpsc::channel::<(tokio::net::TcpStream, SocketAddr)>(4);
    for listener in listeners {
        let tx = accept_tx.clone();
        let allowlist = allowed_senders.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, peer)) => {
                        if !allowlist.is_empty() && !allowlist.contains(&peer.ip()) {
                            log::warn!(
                                "rejected connection from {peer}: not in allowed_senders"
                            );
                            drop(stream);
                            continue;
                        }
                        if tx.send((stream, peer)).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        log::error!("accept error: {e}");
                    }
                }
            }
        });
    }
    drop(accept_tx);

    let mut transport = ReceiverTransport::new();
    let mut injector = Injector::new(return_edge, config.receiver.swap_alt_cmd)?;
    if config.receiver.swap_alt_cmd {
        log::info!("modifier remap: Alt->Cmd, Super->Option (swap_alt_cmd=true)");
    }

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut last_clip_hash: u64 = 0;
    // Hashes of clipboard representations that a local write (from the
    // sender) put on the pasteboard and that the poller may read back as
    // if they were fresh local copies. Consumed once so a later genuine
    // copy of the same content is still forwarded.
    let mut self_written_hashes: HashSet<u64> = HashSet::new();

    // Proactive clipboard sync: a background task polls
    // NSPasteboard.changeCount at 10 Hz and publishes the latest clipboard
    // content into a single-slot mailbox. Publishing replaces any event the
    // main loop has not consumed yet, so a newer copy supersedes an older
    // undelivered one instead of being dropped. The main loop deduplicates
    // against last_clip_hash / self_written_hashes and remains the sole
    // owner of transport.send.
    let (clip_wake_tx, mut clip_wake_rx) = tokio::sync::mpsc::channel::<()>(1);
    let clip_mailbox = ClipboardMailbox::new(clip_wake_tx);
    tokio::spawn(proactive_clipboard_poll(clip_mailbox.clone()));

    log::info!("styx-receiver running (return_edge={:?})", return_edge);

    // Periodically recreate the CGEventSource and recompute display bounds.
    // This fixes stale event injection after macOS sleep/wake cycles and
    // handles monitor configuration changes.
    let mut reinit_timer = time::interval(Duration::from_secs(30));
    reinit_timer.tick().await; // consume the immediate first tick

    loop {
        // Wait for a connection on any of the bound listeners.
        log::info!("waiting for connection...");
        let (stream, peer) = tokio::select! {
            maybe = accept_rx.recv() => match maybe {
                Some(pair) => pair,
                None => {
                    log::error!("all accept tasks exited; no listeners remain");
                    break;
                }
            },
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        };
        log::info!("accepted connection from {peer}");
        transport.set_stream(stream);

        // Process events on this connection until it dies.
        // Also accept new connections -- if the sender reconnects, drop the
        // stale socket and switch to the new one immediately.
        loop {
            // Deliver clipboard content captured while no sender was
            // connected, or while the loop was busy with the previous event.
            if let Some(event) = clip_mailbox.take() {
                forward_clipboard_event(
                    &mut transport,
                    &mut last_clip_hash,
                    &mut self_written_hashes,
                    event,
                ).await;
                continue;
            }
            let event = tokio::select! {
                r = time::timeout(RECV_TIMEOUT, transport.recv()) => match r {
                    Ok(Ok(event)) => event,
                    Ok(Err(styx_proto::DecodeError::ConnectionClosed)) => {
                        log::info!("sender disconnected");
                        break;
                    }
                    Ok(Err(e)) => {
                        log::error!("recv error: {e}");
                        break;
                    }
                    Err(_) => {
                        log::warn!("recv timeout, connection dead");
                        break;
                    }
                },
                Some(()) = clip_wake_rx.recv() => {
                    // A new clipboard event is waiting in the mailbox; the
                    // top of the loop takes the latest one.
                    continue;
                },
                maybe = accept_rx.recv() => match maybe {
                    Some((stream, peer)) => {
                        log::info!("new connection from {peer}, replacing existing");
                        injector.release_all_keys();
                        transport.disconnect();
                        transport.set_stream(stream);
                        continue;
                    }
                    None => {
                        log::error!("all accept tasks exited; no listeners remain");
                        break;
                    }
                },
                _ = reinit_timer.tick() => {
                    injector.reinit();
                    continue;
                },
                _ = sigterm.recv() => {
                    injector.release_all_keys();
                    transport.disconnect();
                    log::info!("signal received, shutting down");
                    return Ok(());
                }
                _ = sigint.recv() => {
                    injector.release_all_keys();
                    transport.disconnect();
                    log::info!("signal received, shutting down");
                    return Ok(());
                }
            };
            let returned = handle_event(
                &mut injector,
                &mut transport,
                &mut last_clip_hash,
                &mut self_written_hashes,
                event,
            ).await;
            if returned {
                // Cursor returned to sender. Drain events until we get
                // CaptureEnd to avoid sending duplicate ReturnToSender
                // from buffered mouse motion events.
                loop {
                    match time::timeout(RECV_TIMEOUT, transport.recv()).await {
                        Ok(Ok(Event::CaptureEnd)) => {
                            log::info!("capture end");
                            injector.release_all_keys();
                            break;
                        }
                        Ok(Ok(Event::CaptureBegin { from_bottom, source_height })) => {
                            log::info!("capture begin (from_bottom={from_bottom:.0}, source_height={source_height:.0})");
                            injector.place_cursor_from_bottom(from_bottom);
                            break;
                        }
                        Ok(Ok(_)) => continue, // discard buffered events
                        Ok(Err(_)) | Err(_) => break, // error or timeout
                    }
                }
            }
        }

        injector.release_all_keys();
        transport.disconnect();
    }

    injector.release_all_keys();
    transport.disconnect();
    log::info!("shutdown complete");
    Ok(())
}

/// Returns true if ReturnToSender was sent (caller should drain until CaptureEnd).
async fn handle_event(
    injector: &mut Injector,
    transport: &mut ReceiverTransport,
    last_clip_hash: &mut u64,
    self_written_hashes: &mut HashSet<u64>,
    event: Event,
) -> bool {
    match event {
        Event::MouseMotion { dx, dy } => {
            let hit_edge = injector.inject_mouse_motion(dx, dy);
            if hit_edge {
                let (from_bottom, source_height) = injector.cursor_from_bottom();
                log::info!("cursor hit return edge (from_bottom={from_bottom:.0}, height={source_height:.0})");
                injector.release_all_keys();
                // Clipboard stays in sync via the proactive_clipboard_poll
                // task, so no read happens here. This avoids the
                // pasteboard-not-yet-settled race when the user hits
                // Cmd+C and immediately crosses back.
                let _ = transport.send(&Event::ReturnToSender { from_bottom, source_height }).await;
                return true;
            }
        }
        Event::MouseButton { button, state } => {
            injector.inject_mouse_button(button, state);
        }
        Event::MouseScroll { axis, value } => {
            injector.inject_scroll(axis, value);
        }
        Event::KeyPress { code } => {
            injector.inject_key(code, true);
        }
        Event::KeyRelease { code } => {
            injector.inject_key(code, false);
        }
        Event::CaptureBegin { from_bottom, source_height } => {
            log::info!("capture begin (from_bottom={from_bottom:.0}, source_height={source_height:.0})");
            injector.place_cursor_from_bottom(from_bottom);
        }
        Event::CaptureEnd => {
            log::info!("capture end");
            injector.release_all_keys();
        }
        Event::Heartbeat => {
            let _ = transport.send(&Event::HeartbeatAck).await;
        }
        Event::ClipboardData { text } => {
            log::debug!("received clipboard text from sender ({} bytes)", text.len());
            self_written_hashes.clear();
            *last_clip_hash = clipboard::hash_text(&text);
            clipboard::write_clipboard(&text).await;
        }
        Event::ClipboardImage { format, data } => {
            log::info!(
                "received clipboard image from sender ({}, {} bytes)",
                format,
                data.len(),
            );
            self_written_hashes.clear();
            *last_clip_hash = clipboard::hash_image(&format, &data);
            let fmt = format.clone();
            let _ = tokio::task::spawn_blocking(move || {
                clipboard_image::write_clipboard_image(&fmt, &data);
            })
            .await;
        }
        Event::ClipboardHtml { html, plain } => {
            log::info!(
                "received clipboard html from sender ({} html bytes, {} plain bytes)",
                html.len(),
                plain.len(),
            );
            self_written_hashes.clear();
            *last_clip_hash = clipboard::hash_html(&html, &plain);
            // Writing HTML also sets the plain-text fallback on NSPasteboard.
            // If the pasteboard poller reads that fallback back before the
            // next genuine copy, it must not be mistaken for a local copy and
            // echoed back to the sender (which would overwrite the rich
            // clipboard on the Linux side with plain text).
            if !plain.is_empty() {
                self_written_hashes.insert(clipboard::hash_text(&plain));
            }
            let h = html.clone();
            let p = plain.clone();
            let _ = tokio::task::spawn_blocking(move || {
                clipboard_image::write_clipboard_html(&h, &p);
            })
            .await;
        }
        Event::ReturnToSender { .. } | Event::HeartbeatAck => {}
    }
    false
}

/// Hash used to deduplicate a clipboard event against what this side last
/// sent, received, or wrote locally. Kind-prefixed so text/image/html never
/// collide.
fn clip_event_hash(event: &Event) -> Option<u64> {
    match event {
        Event::ClipboardImage { format, data } => Some(clipboard::hash_image(format, data)),
        Event::ClipboardData { text } => Some(clipboard::hash_text(text)),
        Event::ClipboardHtml { html, plain } => Some(clipboard::hash_html(html, plain)),
        _ => None,
    }
}

/// Decide whether a clipboard event produced by the local pasteboard poller
/// should be forwarded to the sender, updating dedupe state in place.
///
/// Three cases are suppressed:
/// - the content duplicates what we last sent or received (`last_clip_hash`);
/// - the content is a representation we just wrote locally from an inbound
///   clipboard event (currently the plain-text fallback of `ClipboardHtml`);
/// - not a clipboard event at all.
///
/// A self-written hash is consumed on match, so if the user genuinely copies
/// the same content again later it is forwarded.
fn accept_polled_clipboard(
    event: &Event,
    last_clip_hash: &mut u64,
    self_written_hashes: &mut HashSet<u64>,
) -> bool {
    let Some(h) = clip_event_hash(event) else {
        return false;
    };
    if h == *last_clip_hash {
        self_written_hashes.remove(&h);
        return false;
    }
    if self_written_hashes.remove(&h) {
        log::debug!("suppressing clipboard echo of a local write");
        return false;
    }
    // This is genuinely new local clipboard content. Any other pending
    // self-written hashes from an older inbound write are stale now.
    self_written_hashes.clear();
    *last_clip_hash = h;
    true
}

async fn forward_clipboard_event(
    transport: &mut ReceiverTransport,
    last_clip_hash: &mut u64,
    self_written_hashes: &mut HashSet<u64>,
    event: Event,
) {
    if !accept_polled_clipboard(&event, last_clip_hash, self_written_hashes) {
        return;
    }
    match &event {
        Event::ClipboardImage { format, data } => log::info!(
            "proactive clipboard image to sender ({}, {} bytes)",
            format,
            data.len(),
        ),
        Event::ClipboardHtml { html, plain } => log::info!(
            "proactive clipboard html to sender ({} html bytes, {} plain bytes)",
            html.len(),
            plain.len(),
        ),
        Event::ClipboardData { text } => log::debug!(
            "proactive clipboard text to sender ({} bytes)",
            text.len(),
        ),
        _ => {}
    }
    let _ = transport.send(&event).await;
}

/// Single-slot latest-value mailbox between the pasteboard poller and the
/// main loop. Publishing replaces whatever was undelivered; the wake channel
/// carries a single coalesced wakeup (capacity 1).
#[derive(Clone)]
struct ClipboardMailbox {
    latest: Arc<Mutex<Option<Event>>>,
    wake: tokio::sync::mpsc::Sender<()>,
}

impl ClipboardMailbox {
    fn new(wake: tokio::sync::mpsc::Sender<()>) -> Self {
        ClipboardMailbox {
            latest: Arc::new(Mutex::new(None)),
            wake,
        }
    }

    /// Store `event` as the latest clipboard content and wake the main loop.
    /// Returns false if the main loop has gone away.
    fn publish(&self, event: Event) -> bool {
        *self.latest.lock().unwrap() = Some(event);
        match self.wake.try_send(()) {
            Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Full(())) => true,
            Err(tokio::sync::mpsc::error::TrySendError::Closed(())) => false,
        }
    }

    fn take(&self) -> Option<Event> {
        self.latest.lock().unwrap().take()
    }
}

/// Polls `NSPasteboard.changeCount` at 10 Hz. On every bump, reads the
/// clipboard (image first, then HTML, then text via pbpaste) and publishes
/// an `Event` into the single-slot mailbox so the main loop can dedup and
/// transmit. Runs for the lifetime of the process; survives sender
/// disconnects because publishing replaces any undelivered older event in
/// the mailbox (newer content supersedes it).
///
/// Starts by reading the current changeCount and treating it as the
/// baseline so existing pasteboard contents at startup are NOT
/// re-synced; that avoids spamming the sender on every reconnect.
async fn proactive_clipboard_poll(mailbox: ClipboardMailbox) {
    let mut last_change: isize = tokio::task::spawn_blocking(clipboard_image::pasteboard_change_count)
        .await
        .unwrap_or(0);
    let mut ticker = time::interval(Duration::from_millis(100));
    ticker.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    // Consume the immediate first tick -- interval() fires immediately by default.
    ticker.tick().await;

    loop {
        ticker.tick().await;

        let current = match tokio::task::spawn_blocking(clipboard_image::pasteboard_change_count).await {
            Ok(c) => c,
            Err(e) => {
                log::warn!("pasteboard_change_count join error: {e}");
                continue;
            }
        };
        if current == last_change {
            continue;
        }
        last_change = current;

        // Preference order: image > html > plain text. Image is the
        // heaviest-content type, html carries more context than plain,
        // plain is the lowest-common-denominator fallback. Both image
        // and html reads dedupe internally against their own hashes so
        // we do not re-send when the pasteboard has the same content
        // as a previous sync.
        let image = tokio::task::spawn_blocking(clipboard_image::read_clipboard_image)
            .await
            .ok()
            .flatten();
        let event = if let Some((format, data)) = image {
            Event::ClipboardImage { format, data }
        } else {
            let html = tokio::task::spawn_blocking(clipboard_image::read_clipboard_html)
                .await
                .ok()
                .flatten();
            if let Some((html, plain)) = html {
                Event::ClipboardHtml { html, plain }
            } else if let Some(text) = clipboard::read_clipboard().await {
                Event::ClipboardData { text }
            } else {
                continue;
            }
        };

        // Publish as the latest value: if the main loop has not consumed
        // the previous event yet, this newer one replaces it rather than
        // being dropped (and the older one is not delivered stale later).
        if !mailbox.publish(event) {
            // Main loop ended; nothing to do.
            return;
        }
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn html_plain_fallback_echo_is_suppressed_once() {
        let html = "<b>hello</b>";
        let plain = "hello";
        let mut last_hash = clipboard::hash_html(html, plain);
        let mut self_written = HashSet::new();
        self_written.insert(clipboard::hash_text(plain));

        let echo = Event::ClipboardData { text: plain.to_string() };
        assert!(!accept_polled_clipboard(&echo, &mut last_hash, &mut self_written));
        assert!(self_written.is_empty(), "self-written hash is consumed on match");

        // A later genuine copy of the same plain text must be forwarded.
        assert!(accept_polled_clipboard(&echo, &mut last_hash, &mut self_written));
        assert_eq!(last_hash, clipboard::hash_text(plain));

        // ...and a duplicate of what we just forwarded is suppressed again.
        assert!(!accept_polled_clipboard(&echo, &mut last_hash, &mut self_written));
    }

    #[test]
    fn inbound_text_and_image_echoes_are_suppressed_by_last_hash() {
        let mut last_hash = clipboard::hash_text("typed on linux");
        let mut self_written = HashSet::new();

        let text = Event::ClipboardData { text: "typed on linux".into() };
        assert!(!accept_polled_clipboard(&text, &mut last_hash, &mut self_written));

        let image = Event::ClipboardImage {
            format: "image/png".into(),
            data: vec![1, 2, 3],
        };
        last_hash = clipboard::hash_image("image/png", &[1, 2, 3]);
        assert!(!accept_polled_clipboard(&image, &mut last_hash, &mut self_written));
    }

    #[test]
    fn html_echo_matching_last_hash_is_suppressed() {
        let html = "<i>x</i>";
        let plain = "x";
        let mut last_hash = clipboard::hash_html(html, plain);
        let mut self_written = HashSet::new();
        let event = Event::ClipboardHtml { html: html.into(), plain: plain.into() };
        assert!(!accept_polled_clipboard(&event, &mut last_hash, &mut self_written));
    }

    #[test]
    fn new_local_copy_is_forwarded_and_updates_hash() {
        let mut last_hash = clipboard::hash_html("<b>old</b>", "old");
        let mut self_written = HashSet::new();
        let event = Event::ClipboardData { text: "fresh local copy".into() };
        assert!(accept_polled_clipboard(&event, &mut last_hash, &mut self_written));
        assert_eq!(last_hash, clipboard::hash_text("fresh local copy"));
    }

    #[test]
    fn mailbox_keeps_latest_event() {
        let (tx, _rx) = tokio::sync::mpsc::channel::<()>(1);
        let mailbox = ClipboardMailbox::new(tx);
        assert!(mailbox.publish(Event::ClipboardData { text: "first".into() }));
        assert!(mailbox.publish(Event::ClipboardData { text: "second".into() }));
        match mailbox.take() {
            Some(Event::ClipboardData { text }) => assert_eq!(text, "second"),
            other => panic!("expected latest text event, got {other:?}"),
        }
        assert!(mailbox.take().is_none());
    }
}
