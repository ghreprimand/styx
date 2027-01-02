mod capture;
mod clipboard;
mod evdev;
mod hyprland;
mod keys;
mod transport;

use std::future::poll_fn;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use serde::Deserialize;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time;

use styx_proto::Event;

use capture::{CaptureEvent, Edge};
use evdev::{KeyboardRead, KeyboardSet, KeyboardSource};
use transport::SenderTransport;

#[derive(Parser)]
#[command(name = "styx-sender", about = "Styx software KVM sender", version)]
struct Cli {
    #[arg(short, long, default_value = "~/.config/styx/config.toml")]
    config: String,
}

#[derive(Deserialize)]
struct Config {
    sender: SenderConfig,
}

#[derive(Deserialize)]
struct SenderConfig {
    /// Single receiver address (kept for backwards compatibility).
    #[serde(default)]
    receiver_host: Option<String>,
    /// Multiple receiver addresses; the sender tries each in order.
    #[serde(default)]
    receiver_hosts: Option<Vec<String>>,
    receiver_port: u16,
    /// Single monitor name (kept for backwards compatibility).
    #[serde(default)]
    monitor: Option<String>,
    /// Multiple monitor names; the sender creates a layer surface on
    /// each one's configured edge and treats the union as one virtual
    /// edge for cursor mapping.
    #[serde(default)]
    monitors: Option<Vec<String>>,
    edge: String,
    #[serde(default)]
    keyboard_device: Option<String>,
    #[serde(default)]
    heartbeat: HeartbeatConfig,
}

#[derive(Deserialize)]
struct HeartbeatConfig {
    #[serde(default = "default_active_ms")]
    active_interval_ms: u64,
    #[serde(default = "default_idle_ms")]
    idle_interval_ms: u64,
    #[serde(default = "default_miss_threshold")]
    miss_threshold: u32,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        HeartbeatConfig {
            active_interval_ms: default_active_ms(),
            idle_interval_ms: default_idle_ms(),
            miss_threshold: default_miss_threshold(),
        }
    }
}

fn default_active_ms() -> u64 { 1000 }
fn default_idle_ms() -> u64 { 5000 }
fn default_miss_threshold() -> u32 { 3 }

fn parse_edge(s: &str) -> Result<Edge, String> {
    match s.to_lowercase().as_str() {
        "left" => Ok(Edge::Left),
        "right" => Ok(Edge::Right),
        "top" => Ok(Edge::Top),
        "bottom" => Ok(Edge::Bottom),
        _ => Err(format!("invalid edge: '{}' (expected left/right/top/bottom)", s)),
    }
}

fn expand_path(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
        #[cfg(unix)]
        unsafe {
            let uid = libc::getuid();
            let pw = libc::getpwuid(uid);
            if !pw.is_null() {
                let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
                if let Ok(s) = dir.to_str() {
                    return PathBuf::from(s).join(rest);
                }
            }
        }
    }
    PathBuf::from(path)
}

fn load_config(path: &str) -> Result<Config, Box<dyn std::error::Error>> {
    let path = expand_path(path);
    let contents = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read config at {}: {e}", path.display()))?;
    let config: Config = toml::from_str(&contents)?;
    Ok(config)
}

fn resolve_monitors(cfg: &SenderConfig) -> Result<Vec<String>, String> {
    if let Some(list) = &cfg.monitors {
        if list.is_empty() {
            return Err("`monitors` is empty; list at least one monitor".into());
        }
        return Ok(list.clone());
    }
    if let Some(m) = &cfg.monitor {
        return Ok(vec![m.clone()]);
    }
    Err("config must set either `monitor` or `monitors` in [sender]".into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let cli = Cli::parse();
    let config = load_config(&cli.config)?;
    let edge = parse_edge(&config.sender.edge)?;
    let monitors = resolve_monitors(&config.sender)?;

    let kbd_source = match &config.sender.keyboard_device {
        Some(path) => KeyboardSource::Explicit(PathBuf::from(path)),
        None => KeyboardSource::Auto,
    };

    let mut hosts: Vec<String> = Vec::new();
    if let Some(host) = &config.sender.receiver_host {
        hosts.push(host.clone());
    }
    if let Some(extra) = &config.sender.receiver_hosts {
        for h in extra {
            if !hosts.contains(h) {
                hosts.push(h.clone());
            }
        }
    }
    if hosts.is_empty() {
        return Err("config must set receiver_host or receiver_hosts".into());
    }

    let addrs: Vec<SocketAddr> = hosts
        .iter()
        .map(|h| format!("{h}:{}", config.sender.receiver_port).parse())
        .collect::<Result<_, _>>()?;

    let mut transport = SenderTransport::new(addrs);
    let mut wayland_capture = capture::Capture::new(&monitors, edge)?;
    let mut keyboards = KeyboardSet::new(kbd_source);
    keyboards.rescan(false);
    if keyboards.is_empty() {
        if let Some(path) = &config.sender.keyboard_device {
            return Err(format!("failed to open keyboard_device {path}").into());
        }
        log::warn!("no keyboard found in /dev/input/by-id/; waiting for one to appear");
    }
    // Rescan for keyboards that appear later (hotplug, or a multi-mode
    // keyboard switching between its dongle and cable).
    let mut kbd_rescan_interval = time::interval(Duration::from_secs(2));
    kbd_rescan_interval.tick().await;

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;

    let mut capturing = false;
    let mut return_cooldown: Option<time::Instant>;
    let mut last_clip_hash: u64 = 0;
    let mut clean_exit = false;

    // Tracks rapid compositor force-release cycles so we can back off.
    // Each time the compositor pulls our pointer grab while we were
    // actively capturing, we arm return_cooldown so the next pointer
    // Enter is ignored; if the releases keep happening in quick
    // succession, the cooldown grows exponentially up to 30s to
    // prevent the evdev keyboard grab from cycling hundreds of times
    // per second and locking the user out of typing.
    let mut force_release_streak: u32 = 0;
    let mut force_release_last: Option<time::Instant> = None;

    clipboard::check_tools();
    log::info!("styx-sender running (monitors={:?}, edge={:?})", monitors, edge);

    // Outer loop: connect, run event loop, reconnect on failure.
    'outer: loop {
        // `connect()` retries forever with backoff. Race it against the
        // shutdown signals so stop/restart does not hang while the receiver
        // is unreachable (asleep, off, wrong address).
        tokio::select! {
            result = transport.connect() => {
                result?;
            }
            _ = sigterm.recv() => {
                log::info!("SIGTERM received, shutting down");
                clean_exit = true;
                break 'outer;
            }
            _ = sigint.recv() => {
                log::info!("SIGINT received, shutting down");
                clean_exit = true;
                break 'outer;
            }
        }
        // Brief settle time so the receiver's event loop can start
        // processing before we fire recv().
        time::sleep(Duration::from_millis(50)).await;

        // Block capture for a short window after connecting. Queued
        // Wayland pointer-enter events from the edge surface can fire
        // immediately and grab the keyboard while the user is typing
        // locally.
        return_cooldown = Some(time::Instant::now() + Duration::from_millis(500));

        let mut missed_heartbeats: u32 = 0;
        let mut heartbeat_interval = time::interval(Duration::from_millis(
            config.sender.heartbeat.idle_interval_ms,
        ));
        // Consume the first immediate tick so it doesn't fire right away.
        heartbeat_interval.tick().await;

        // Inner loop: process events on a live connection.
        loop {
            tokio::select! {
                event = poll_fn(|cx| wayland_capture.poll_event(cx)) => {
                    let Some(event) = event else {
                        log::error!("wayland capture ended");
                        break 'outer;
                    };
                    match event {
                        CaptureEvent::Begin { from_bottom, source_height } => {
                            if capturing || keyboards.is_empty() {
                                if keyboards.is_empty() {
                                    wayland_capture.release();
                                }
                                continue;
                            }
                            if let Some(cooldown_until) = return_cooldown {
                                if time::Instant::now() < cooldown_until {
                                    wayland_capture.release();
                                    continue;
                                }
                            }
                            return_cooldown = None;
                            capturing = true;
                            missed_heartbeats = 0;
                            heartbeat_interval = time::interval(Duration::from_millis(
                                config.sender.heartbeat.active_interval_ms,
                            ));
                            heartbeat_interval.tick().await;

                            if !keyboards.grab() {
                                log::error!("evdev grab failed on every keyboard");
                                capturing = false;
                                wayland_capture.release();
                                continue;
                            }

                            for event in keyboards.seed_held_modifiers() {
                                let _ = transport.send(&event).await;
                            }
                            let _ = transport.send(&Event::CaptureBegin { from_bottom, source_height }).await;
                            log::info!("capture active");

                            // Preference order image > html > plain.
                            // Only one clipboard event is sent per crossover.
                            if let Some((format, data)) = clipboard::read_clipboard_image().await {
                                let h = clipboard::hash_image(&format, &data);
                                if h != last_clip_hash {
                                    last_clip_hash = h;
                                    log::info!("sent clipboard image ({}, {} bytes) to receiver", format, data.len());
                                    let _ = transport.send(&Event::ClipboardImage { format, data }).await;
                                }
                            } else if let Some((html, plain)) = clipboard::read_clipboard_html().await {
                                let h = clipboard::hash_html(&html, &plain);
                                if h != last_clip_hash {
                                    last_clip_hash = h;
                                    log::info!(
                                        "sent clipboard html to receiver ({} html bytes, {} plain bytes)",
                                        html.len(), plain.len(),
                                    );
                                    let _ = transport.send(&Event::ClipboardHtml { html, plain }).await;
                                }
                            } else if let Some(text) = clipboard::read_clipboard().await {
                                let h = clipboard::hash_text(&text);
                                if h != last_clip_hash {
                                    last_clip_hash = h;
                                    let _ = transport.send(&Event::ClipboardData { text }).await;
                                    log::debug!("sent clipboard text to receiver");
                                }
                            }
                        }
                        CaptureEvent::Released => {
                            if capturing {
                                log::warn!("compositor forced pointer release, ending capture");
                                release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;

                                let now = time::Instant::now();
                                let close = force_release_last
                                    .map(|t| now.duration_since(t) < Duration::from_secs(1))
                                    .unwrap_or(false);
                                force_release_streak = if close {
                                    force_release_streak.saturating_add(1)
                                } else {
                                    1
                                };
                                force_release_last = Some(now);
                                let cooldown_ms = match force_release_streak {
                                    1 => 300,
                                    2..=4 => 1_000,
                                    5..=20 => 5_000,
                                    _ => 30_000,
                                };
                                if force_release_streak >= 5 {
                                    log::error!(
                                        "pointer grab contention: {} force-releases in quick succession, backing off {} ms",
                                        force_release_streak,
                                        cooldown_ms,
                                    );
                                }
                                return_cooldown = Some(now + Duration::from_millis(cooldown_ms));
                                // Also silence the Wayland-side Enter
                                // handler for the same window. Without
                                // this, capture.rs keeps re-locking the
                                // pointer on every compositor-driven
                                // Enter, producing hundreds of
                                // Leave-while-locked warnings per
                                // second and starving input events.
                                wayland_capture.suppress_grab_until(
                                    std::time::Instant::now() + Duration::from_millis(cooldown_ms),
                                );
                            }
                        }
                        CaptureEvent::Input(event) => {
                            if capturing {
                                if let Err(e) = transport.send(&event).await {
                                    log::error!("send error: {e}");
                                    release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;
                                    break; // reconnect
                                }
                            }
                        }
                    }
                }

                read = poll_fn(|cx| keyboards.poll_read(cx)), if capturing => {
                    let events = match read {
                        KeyboardRead::Events(events) => events,
                        // Release whatever the lost keyboard was holding
                        // so it doesn't stay stuck on the receiver.
                        KeyboardRead::Lost(releases) => releases,
                    };
                    let mut send_failed = false;
                    for event in events {
                        if let Err(e) = transport.send(&event).await {
                            log::error!("send error: {e}");
                            send_failed = true;
                            break;
                        }
                    }
                    if send_failed {
                        release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;
                        break; // reconnect
                    }
                    if keyboards.is_empty() {
                        log::warn!("no keyboards left, ending capture");
                        release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;
                    }
                }

                _ = kbd_rescan_interval.tick() => {
                    // A keyboard added mid-capture may already hold
                    // modifiers; tell the receiver about them.
                    for event in keyboards.rescan(capturing) {
                        let _ = transport.send(&event).await;
                    }
                }

                result = transport.recv(), if transport.is_connected() => {
                    match result {
                        Ok(Event::ReturnToSender { from_bottom, source_height }) => {
                            wayland_capture.set_max_from_bottom(source_height);
                            log::info!("return signal received (from_bottom={from_bottom:.0})");
                            release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;

                            let mut geoms: Vec<hyprland::MonitorGeometry> = Vec::new();
                            for name in &monitors {
                                if let Ok(g) = hyprland::get_monitor(name).await {
                                    geoms.push(g);
                                }
                            }
                            if let Some((x, y)) = compute_return_warp(&geoms, edge, from_bottom) {
                                let _ = hyprland::warp_cursor(x, y).await;
                            }

                            return_cooldown = Some(time::Instant::now() + Duration::from_millis(100));
                            missed_heartbeats = 0;
                            heartbeat_interval = time::interval(Duration::from_millis(
                                config.sender.heartbeat.idle_interval_ms,
                            ));
                            heartbeat_interval.tick().await;
                        }
                        Ok(Event::HeartbeatAck) => {
                            missed_heartbeats = 0;
                        }
                        Ok(Event::ClipboardData { text }) => {
                            log::debug!("received clipboard text from receiver ({} bytes)", text.len());
                            last_clip_hash = clipboard::hash_text(&text);
                            clipboard::write_clipboard(&text).await;
                        }
                        Ok(Event::ClipboardImage { format, data }) => {
                            log::info!(
                                "received clipboard image from receiver ({}, {} bytes)",
                                format,
                                data.len(),
                            );
                            last_clip_hash = clipboard::hash_image(&format, &data);
                            clipboard::write_clipboard_image(&format, &data).await;
                        }
                        Ok(Event::ClipboardHtml { html, plain }) => {
                            // wl-copy only accepts a single MIME type per
                            // invocation, so we write the plain-text
                            // fallback and discard the html. Linux apps
                            // overwhelmingly paste text/plain anyway.
                            log::info!(
                                "received clipboard html from receiver ({} html bytes, {} plain bytes); writing plain",
                                html.len(), plain.len(),
                            );
                            // Record the hash of what actually lands on the
                            // Wayland clipboard, not of the payload that
                            // arrived. Only the plain fallback is written (the
                            // HTML half is discarded), so hashing the HTML
                            // payload would make the next crossover read back
                            // plain text, see a different hash, and send that
                            // degraded text back to the Mac -- replacing the
                            // rich clipboard there with plain text.
                            let to_write = if plain.is_empty() { strip_html_tags(&html) } else { plain };
                            last_clip_hash = clipboard::hash_text(&to_write);
                            clipboard::write_clipboard(&to_write).await;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            log::error!("recv error: {e}");
                            release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;
                            transport.disconnect();
                            time::sleep(Duration::from_secs(1)).await;
                            break; // reconnect
                        }
                    }
                }

                _ = heartbeat_interval.tick(), if transport.is_connected() => {
                    if missed_heartbeats >= config.sender.heartbeat.miss_threshold {
                        log::warn!("heartbeat timeout, connection dead");
                        release_capture(&mut capturing, &mut keyboards, &mut wayland_capture, &mut transport).await;
                        transport.disconnect();
                        time::sleep(Duration::from_secs(1)).await;
                        break; // reconnect
                    } else {
                        let _ = transport.send(&Event::Heartbeat).await;
                        missed_heartbeats += 1;
                    }
                }

                _ = sigterm.recv() => {
                    log::info!("SIGTERM received, shutting down");
                    clean_exit = true;
                    break 'outer;
                }
                _ = sigint.recv() => {
                    log::info!("SIGINT received, shutting down");
                    clean_exit = true;
                    break 'outer;
                }
            }
        }
    }

    // Graceful shutdown.
    if capturing {
        let release_events = keyboards.release_all();
        for event in &release_events {
            let _ = transport.send(event).await;
        }
        let _ = transport.send(&Event::CaptureEnd).await;
        keyboards.ungrab();
    }
    transport.disconnect();
    log::info!("shutdown complete");

    if clean_exit {
        Ok(())
    } else {
        Err("wayland connection lost".into())
    }
}

async fn release_capture(
    capturing: &mut bool,
    keyboards: &mut KeyboardSet,
    wayland: &mut capture::Capture,
    transport: &mut SenderTransport,
) {
    if !*capturing {
        return;
    }
    *capturing = false;

    let release_events = keyboards.release_all();
    for event in &release_events {
        let _ = transport.send(event).await;
    }
    let _ = transport.send(&Event::CaptureEnd).await;
    keyboards.ungrab();
    wayland.release();
    log::info!("capture ended");
}

/// Strip HTML tags and collapse whitespace, producing a best-effort
/// plain-text rendering of an HTML fragment. Only used when the sender
/// received a `ClipboardHtml` with an empty `plain` field and must
/// still hand wl-copy something meaningful. Not a full HTML parser --
/// deliberately simple: drop everything between `<` and `>`, decode
/// the five XML entities, collapse runs of whitespace to a single
/// space. Good enough for the typical "user copied a paragraph from a
/// browser and wants to paste plain text into a terminal" case.
fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    // Decode `&amp;` last so `&amp;lt;` becomes the literal text `&lt;`
    // instead of being double-decoded to `<`.
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Compute the Linux cursor position to warp to when the receiver sends
/// `ReturnToSender`.
///
/// `from_bottom` is measured along the axis perpendicular to `edge` (Y for
/// left/right, X for top/bottom), from the far end of the combined span.
/// The returned coordinate sits just inside the configured edge of whichever
/// monitor owns that position (or the nearest monitor if it falls in a gap).
fn compute_return_warp(
    geoms: &[hyprland::MonitorGeometry],
    edge: capture::Edge,
    from_bottom: f64,
) -> Option<(i32, i32)> {
    if geoms.is_empty() {
        return None;
    }
    let from_bottom = from_bottom.round() as i32;

    match edge {
        capture::Edge::Left | capture::Edge::Right => {
            let combined_bottom = geoms.iter().map(|g| g.y + g.height).max()?;
            let target_y = combined_bottom - from_bottom;
            let target = geoms
                .iter()
                .find(|g| target_y >= g.y && target_y < g.y + g.height)
                .or_else(|| {
                    geoms.iter().min_by_key(|g| {
                        let mid = g.y + g.height / 2;
                        (mid - target_y).abs()
                    })
                })?;
            let y = target_y.clamp(target.y, target.y + target.height - 1);
            let x = match edge {
                capture::Edge::Left => target.x + 2,
                capture::Edge::Right => target.x + target.width - 2,
                _ => unreachable!(),
            };
            Some((x, y))
        }
        capture::Edge::Top | capture::Edge::Bottom => {
            let combined_right = geoms.iter().map(|g| g.x + g.width).max()?;
            let target_x = combined_right - from_bottom;
            let target = geoms
                .iter()
                .find(|g| target_x >= g.x && target_x < g.x + g.width)
                .or_else(|| {
                    geoms.iter().min_by_key(|g| {
                        let mid = g.x + g.width / 2;
                        (mid - target_x).abs()
                    })
                })?;
            let x = target_x.clamp(target.x, target.x + target.width - 1);
            let y = match edge {
                capture::Edge::Top => target.y + 2,
                capture::Edge::Bottom => target.y + target.height - 2,
                _ => unreachable!(),
            };
            Some((x, y))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(_name: &str, x: i32, y: i32, width: i32, height: i32) -> hyprland::MonitorGeometry {
        hyprland::MonitorGeometry { x, y, width, height }
    }

    // Single 1920x1080 monitor with the crossover edge on the bottom: a return
    // at the Mac's far right (from_bottom = 0) must land on the Linux monitor's
    // bottom edge, and crossing at the far left must also land on the bottom
    // edge (not jump to the top of the monitor).
    #[test]
    fn bottom_edge_warps_to_bottom_edge() {
        let geoms = [mon("DP-1", 0, 0, 1920, 1080)];
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Bottom, 0.0),
            Some((1919, 1078))
        );
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Bottom, 1000.0),
            Some((920, 1078))
        );
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Bottom, 5000.0),
            Some((0, 1078))
        );
    }

    #[test]
    fn top_edge_warps_to_top_edge() {
        let geoms = [mon("DP-1", 0, 0, 1920, 1080)];
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Top, 0.0),
            Some((1919, 2))
        );
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Top, 1920.0),
            Some((0, 2))
        );
    }

    #[test]
    fn top_bottom_span_uses_x_ranges_across_monitors() {
        // Two side-by-side monitors: left 1920 wide, right 2560 wide.
        let geoms = [
            mon("DP-1", 0, 0, 1920, 1080),
            mon("DP-2", 1920, 0, 2560, 1440),
        ];
        // Distance from the combined right edge (4480).
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Bottom, 100.0),
            Some((4380, 1438))
        );
        // Falls onto the left monitor.
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Top, 3000.0),
            Some((1480, 2))
        );
    }

    #[test]
    fn left_right_edges_still_use_y_ranges() {
        let geoms = [
            mon("DP-1", 0, 0, 1920, 1080),
            mon("DP-2", 100, 1080, 2560, 1440),
        ];
        // Right edge: from_bottom measured up from combined bottom (2520).
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Right, 100.0),
            Some((2658, 2420))
        );
        assert_eq!(
            compute_return_warp(&geoms, capture::Edge::Left, 2000.0),
            Some((2, 520))
        );
    }

    #[test]
    fn empty_geometry_returns_none() {
        assert_eq!(compute_return_warp(&[], capture::Edge::Right, 0.0), None);
    }

    #[test]
    fn strip_html_tags_single_decodes_entities() {
        assert_eq!(strip_html_tags("<b>a &amp; b</b>"), "a & b");
        assert_eq!(strip_html_tags("&amp;lt;"), "&lt;");
        assert_eq!(strip_html_tags("x &lt; y &gt; z"), "x < y > z");
        assert_eq!(strip_html_tags("a&nbsp;&nbsp;b"), "a b");
    }
}
