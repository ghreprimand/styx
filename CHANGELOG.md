# Changelog

All notable changes to styx are documented here. Versions follow semantic versioning: the major version tracks wire-protocol compatibility, the minor version tracks feature additions, the patch version tracks bug fixes and non-breaking tweaks.

## Relay 0.5.10 — 2026-12-07

Released as **Styx Relay 0.5.10**, tag `relay-v0.5.10`, from `feat/hybrid-relay`.

### Fixed

- Includes the standard 0.5.10 clipboard fix: the sender writes received text as `text/plain;charset=utf-8`.
- The Linux receiver applies the same fix to text and rich-text clipboard writes, so text received from upstream, including the plain-text form of rich text, is always offered as `text/plain`.

### Compatibility

- No wire-protocol changes. Existing relay configurations remain valid.
- Binaries report `0.5.10+relay`. The macOS receiver is unchanged apart from its version number.

## 0.5.10 — 2026-12-07

### Fixed

- **Text from the Mac that could not be pasted on Linux.** The sender wrote received text with `wl-copy` and no MIME type, so `wl-copy` inferred one from the content. Text that resembles a file format was published under that format alone. Copied email source, for example, became `message/rfc822` with no `text/plain` offer, and Linux apps could not paste it. Text is now always written as `text/plain;charset=utf-8`.

### Compatibility

- No wire-protocol changes. Compatible with 0.5.9 peers. Only the Linux sender changed; the macOS receiver is unchanged apart from its version number.

## Relay 0.5.9 — 2026-10-08

Released as **Styx Relay 0.5.9**, tag `relay-v0.5.9`, from `feat/hybrid-relay`.

### Fixed

- Includes the standard 0.5.9 keyboard mode-switching, hotplug, and shared modifier ownership fixes from [PR #3](https://github.com/ghreprimand/styx/pull/3).
- Modifiers held before capture or on a keyboard added during capture are synchronized and released correctly when their keyboard disappears. Releasing a key on one keyboard preserves it while another still holds it.

### Compatibility

- No wire-protocol changes. Existing relay configurations remain valid, and explicit `keyboard_device` selection retains single-keyboard capture.
- Binaries report `0.5.9+relay`. Linux receiving, input forwarding, and clipboard synchronization across the chain remain available. Capturing the Mac's own keyboard and mouse remains unimplemented.

## 0.5.9 — 2026-10-08

### Fixed

- **Typing after a keyboard changes connection mode.** When `keyboard_device` is unset, the sender captures all detected keyboards in `/dev/input/by-id/`, so switching between a keyboard's dongle and wired interfaces continues to work. New devices are detected every two seconds, including during capture. Disconnecting a keyboard releases its keys while capture continues on the remaining keyboards; losing the last keyboard ends capture.
- **Held modifiers across multiple keyboards.** Per-device key ownership preserves a modifier until every keyboard holding it releases it. Modifiers held at crossover or on a keyboard added during capture are tracked and released correctly when that keyboard disappears. Ten regression tests cover ownership, hotplug modifier state, and repeat behavior.
- Clear evdev readiness on `EAGAIN` so an idle keyboard waits for new input.

Thanks to [rarthur](https://github.com/rarthur) for [PR #3](https://github.com/ghreprimand/styx/pull/3).

### Changed

- Without an explicit keyboard device, the sender can start with no keyboard connected and wait for one. Explicit `keyboard_device` selection still restricts capture to one device and fails at startup if it cannot be opened.
- Updated configuration and GUI documentation to describe capture of all detected keyboards.

### Compatibility

- No wire-protocol changes. Compatible with 0.5.8 peers. Set `keyboard_device` to retain single-keyboard capture.

## Relay 0.5.8 — 2026-10-08

Released as **Styx Relay 0.5.8**, tag `relay-v0.5.8`, from `feat/hybrid-relay`.
This is a separate edition from standard Styx `v0.5.8`.

### Added

- Linux receiver with `/dev/uinput` injection and clipboard support.
- Receiver-to-receiver input forwarding for a Linux sender → relay → downstream receiver chain.
- Clipboard synchronization across the chain, including updates originating on any node.
- Optional primary-display restriction for the relay's forward edge.
- Separate Linux sender, Linux receiver, and macOS receiver release downloads.

### Fixed

- Includes the standard 0.5.8 monitor removal/reconnection fix, including release of active capture when its monitor disappears.

### Scope

- Input still originates from the Linux sender. Capturing input from the Mac's own keyboard and mouse remains unimplemented.
- The wire protocol is unchanged. Use the Relay edition on nodes that need Linux receiver or forwarding support.

## 0.5.8 — 2026-10-08

### Fixed

- **Edge crossing after monitor removal and reconnection.** The sender now tracks output changes and recreates edge surfaces when a configured monitor returns, without requiring a restart. Removing the monitor used for active capture releases keyboard and pointer capture so local input resumes. Thanks to [Aethar01](https://github.com/Aethar01) for [PR #1](https://github.com/ghreprimand/styx/pull/1).

### Compatibility

- No wire-protocol or configuration changes. Compatible with 0.5.7 peers.

## 0.5.7 — 2026-07-09

### Changed

- **License changed from MIT to GPL-3.0-or-later.** The sender's Wayland input-capture code (`styx-sender/src/capture.rs`) is a derivative work of [lan-mouse](https://github.com/feschber/lan-mouse) by Ferdinand Schober, which is licensed under GPL-3.0. Distributing styx under MIT was incompatible with that license, so the project is now GPL-3.0-or-later throughout. There are no functional code changes in this release; it exists to correct the license across the source, packaging manifests, and release artifacts. Attribution to lan-mouse has been added to the derived source file and the README.

## 0.5.6 — 2026-06-27

### Changed

- **Sender GUI: keyboard device is now a dropdown of detected devices.** The "Keyboard device" field was a free-text entry that required hand-typing a full `/dev/input/by-id/...` path, which was error-prone and gave no hint when multiple keyboards were present. It is now a dropdown populated from `/dev/input/by-id` with friendly labels (model name plus resolved event node, e.g. `Vendor Model KB  (event11)`), plus a leading `(auto-detect)` entry that maps to an empty value so the sender falls back to its own detection. A configured device that is currently unplugged is still listed and preserved rather than silently dropped. The **Detect Keyboard** button rescans and repopulates the list. This makes it straightforward to pick the correct keyboard when a wireless mouse receiver also exposes a phantom `-event-kbd` node that the sender's alphabetical auto-detection would otherwise grab.

## 0.5.5 — 2026-06-24

### Fixed

- **Dock (and other bottom/edge reveals) failing to trigger on a shorter display when a taller display sits beside it.** The receiver moved its injected cursor by clamping to the *global bounding box* of all displays rather than to the *union* of the actual display rectangles. When displays are not the same height -- e.g. a built-in laptop panel (bottom edge at y=956) next to a taller external (bottom edge at y=1002) -- the global box bottom is the taller value (1002). Pushing the cursor to the bottom of the shorter panel let it sail ~45 px past the panel's real bottom edge into a phantom strip of the bounding box that belongs to no display. macOS accepts that injected coordinate because it lies inside the bounding rectangle, so the logical cursor came to rest *below* the panel rather than on its bottom row -- and the Dock's per-display bottom-edge reveal (which watches only the panel's real last few rows) never fired. The symptom: with auto-hide on, the Dock revealed only when the cursor happened to stop a few pixels short of the bottom, and essentially never when pushed fully down; a display whose bottom edge coincides with the global maximum worked every time by coincidence. A hardware touchpad was unaffected because macOS constrains real HID input to the union of displays, not the bounding box. The receiver now applies that same union constraint to injected motion: a target already on some display passes through unchanged (so the cursor still crosses shared borders freely), otherwise it is snapped to the nearest point that lies on a real display. This removes the phantom dead band on every non-flush multi-display layout, independent of `return_edge`, display count, or arrangement. Added geometry unit tests covering the overshoot-snaps-to-real-edge case, the taller-display-still-reachable case, free border crossing, and interior no-op. This is the bottom/edge analogue of the return-edge dead-zone fix in 0.5.4; that fix covered only the configured return edge, this one covers ordinary motion against every edge.

## 0.5.4 — 2026-06-23

### Fixed

- **Cursor sticking at the edge of a stacked monitor whose outer edge is set back from the widest display.** When the Mac's return-edge displays were not flush -- e.g. a portrait monitor (right edge at x=1440) stacked above a wider laptop panel (right edge at x=1470) -- the receiver clamped the cursor to the *global* bounding box (x=1469) while testing the return edge against each display's *own* 1 px boundary. On the set-back display the cursor could drift into the strip past its own edge that belongs to no display, where the 1 px "at the edge" test was only satisfied by chance. The result: the cursor appeared to stick at that edge until the user jiggled it back into the band, at which point crossover finally fired. The receiver now decides the return against the specific edge display whose perpendicular span contains the cursor, using that display's own outer boundary, and pins the cursor there -- removing the dead zone so crossover fires the moment the cursor reaches the edge. Flush layouts and the built-in panel are unaffected. Added geometry unit tests covering stacked, set-back, and gap cases.

## 0.5.3 — 2026-04-16

### Changed

- **Monitor matching by description substring.** The sender's `monitors` array now accepts either a Hyprland connector name or a substring of the monitor description (model + serial). Connector names (`HDMI-A-1`, `DP-6`, etc.) can reshuffle across reboots depending on DRM enumeration order, whereas the description is stable. Existing configs using connector names continue to work unchanged.

## 0.5.2 — 2026-04-15

### Fixed

- **Runaway `/tmp/styx-receiver.stderr.log` on networks without a matching `listen_hosts` IP.** When the receiver repeatedly exits because none of its configured bind addresses resolve to a live interface, launchd respawns it every 3 seconds, and each respawn logs a handful of lines that slowly accumulate to ~40 MB per day of continuous no-bind. On startup, the receiver now truncates this file if it exceeds 10 MiB and rebinds stderr via `dup2` to a fresh descriptor so new writes land contiguously rather than past the sparse gap that launchd's pre-opened descriptor would otherwise leave. Log is effectively bounded at 10 MiB permanently, regardless of how long the laptop stays on non-home networks.

### Unchanged

- Auto-reconnect behaviour. When the Mac returns to a network where `listen_hosts` matches a live interface, launchd's existing 3-second `ThrottleInterval` is preserved so the receiver comes back online within a few seconds of network change. No trade-off against responsiveness.

## 0.5.1 — 2026-04-15

### Added

- **`allowed_senders` array in receiver config.** Restricts which peer IPs are allowed to connect. The receiver accepts the TCP handshake (kernel-side, unavoidable once `listen` is called) but drops the connection immediately if the peer's IP is not on the list, before any styx events are read. Leaving the list empty preserves the previous accept-any behaviour.
- Layered security model described in `docs/security.md`: `listen_hosts` controls bind surface; `allowed_senders` controls peer identity. Together they cover the realistic home-LAN threat model (public-wifi exposure, subnet-collision exposure, hostile-LAN peer) without requiring TLS.

### Changed

- No protocol change. 0.5.0 and 0.5.1 peers interoperate without modification.
- README security section expanded to recommend both `listen_hosts` and `allowed_senders` as the default home-only hardening recipe.

## 0.5.0 — 2026-04-15

### Added

- **Rich-text clipboard (HTML)**. New wire event `ClipboardHtml { html, plain }` carries HTML content from the sender alongside a plain-text fallback. When copying rich text from Firefox or Chrome on Linux, the Mac receives both MIME types on `NSPasteboard` and rich-text targets (Mail, Pages, Notes) paste formatted output. Text-only targets (Terminal, Vim) still get clean plain text.
- **TIFF → PNG transcoding on the Mac receiver.** If the pasteboard has `NSPasteboardTypeTIFF` but no PNG (e.g. some legacy image apps, or macOS screenshots in certain modes), the receiver now decodes the TIFF via `NSBitmapImageRep` and ships it as PNG. The Linux side never sees the TIFF; the wire format stays `image/png`. No protocol change from this feature.
- **`listen_hosts` array in the receiver config.** Mirrors the sender's `receiver_hosts`. The receiver binds to every listed host that has a live local interface and exits cleanly if none do, so a laptop on an untrusted network (public wifi, someone else's LAN) refuses to listen at all. DHCP-reserve your home ethernet and wifi IPs and list both; the receiver binds on whichever interface is up. See `docs/security.md` for threat-model rationale.
- **New document: `docs/security.md`.** Threat model, trust boundary, what styx protects and what it does not, hardening recipes.
- **New document: `docs/protocol.md`.** Byte-level wire protocol reference covering framing, all event types, cancellation semantics, and versioning. Sufficient for implementing a compatible client in another language.

### Changed

- **Breaking:** a 0.4.x peer encountering a `ClipboardHtml` event (type byte `0x42`) treats it as unknown and disconnects. A 0.4.x sender never emits 0x42, so clipboard text and image interop between 0.4 and 0.5 continues to work for those types. Upgrade both sides together if you want HTML clipboard support.
- The Mac receiver's proactive clipboard poll now reads HTML between the image path and the plain-text fallback: `Image > HTML > Plain`. On the Linux sender side, edge-cross clipboard send follows the same order.
- `listen_host` (singular, 0.3.x+) continues to work and is merged with `listen_hosts` when both are set, so existing configs need no changes. If neither is set the receiver refuses to start.

### Fixed

- Pinned the homebrew formula's `sha256` to the real v0.4.0 tarball hash (was `"SKIP"`). Users installing via the formula now get integrity verification.

### Requirements

No new user-visible dependencies. The Mac receiver adds `NSBitmapImageRep`, `NSImageRep`, and `NSDictionary` to its `objc2-*` feature flags; these are compile-time and already linked as part of AppKit/Foundation.

## 0.4.0 — 2026-04-15

### Added

- **PNG image clipboard sync** in both directions. Copying an image in Preview, macOS screenshots, GIMP, Firefox's "Copy Image", or any other app that places `image/png` on the clipboard now syncs to the other machine in the same way text does. Capped at 32 MiB per transfer.
- **Proactive macOS clipboard sync.** The receiver polls `NSPasteboard.changeCount` at 10 Hz in a background task and pushes new content to the sender as soon as it lands on the pasteboard. Reduces the worst-case latency between `Cmd+C` on the Mac and `Ctrl+V` on Linux to roughly one poll interval plus network round-trip (~100–150 ms on a LAN).
- **Deferred-to-pbpaste fallback** for lazy pasteboard providers. When the PNG on the macOS pasteboard has not changed since the last sync, the receiver falls through to `pbpaste`, which materialises lazy text providers (e.g. Ghostty `Cmd+C`) correctly via its own `NSRunLoop`.
- **Cancellation-safe frame reader.** `FrameReader` in `styx-proto/src/wire.rs` accumulates bytes in a persistent buffer so a `tokio::select!` cancelling the recv future mid-frame (e.g. when a heartbeat tick fires during a large image transfer) does not lose bytes or desynchronise the stream.
- **Compositor grab-suppression cooldown** on the Linux sender. If Hyprland enters a tight loop pulling the pointer grab back from the edge surface (possible when the Mac receiver is restarting while the cursor is parked on the edge), the sender arms an exponential backoff (300 ms, 1 s, 5 s, 30 s) and silences its Wayland `Enter` handler to prevent the lock/unlock thrash that was starving keyboard input.

### Changed

- **Breaking:** the TCP frame length prefix widened from `u16` big-endian (max 64 KiB) to `u32` big-endian (max 32 MiB). A 0.3.x peer cannot exchange frames with a 0.4.x peer; both the sender and receiver must be upgraded together.
- The receiver no longer reads the pasteboard on cursor-hits-return-edge. The proactive poll has already synced the content by the time the user crosses, and reading on edge-cross introduced a race where `Cmd+C` immediately before crossing would ship stale content (the pasteboard had not finished settling).
- Clipboard hashing now incorporates a leading kind byte (`0x00` for text, `0x01` for image) so text and image hashes never collide in the dedup state.

### Fixed

- Stuck-pointer-grab loop in the sender that caused perceptible keyboard input drops (~10 s of missed keystrokes) when Hyprland force-released the pointer faster than the main loop could drain the resulting `Released` events. The rc4 cooldown gated the evdev keyboard grab but not the Wayland pointer lock; rc7 extends the cooldown into `capture.rs` so the Wayland `Enter` handler short-circuits during the backoff window.
- Transient "Connection reset by peer" after large (>128 KiB) image transfers. Traced to `tokio::io::AsyncReadExt::read_exact` inside a `tokio::select!`: the heartbeat arm could cancel the recv future mid-frame, and the next read interpreted the remaining bytes of the image as a fresh frame length. The new `FrameReader` closes this window.

### Requirements

No new user-visible dependencies. The receiver links `objc2`, `objc2-app-kit` (with the `NSPasteboard` feature), and `objc2-foundation` to read and write PNG data via AppKit; these are compile-time only.

## 0.3.0 — 2026-03-26

### Added

- Text clipboard sync on capture transitions (Linux to Mac on crossover, Mac to Linux on return). UTF-8 only, capped at ~64 KiB, deduplicated against the last-sent hash on each side.
- Multi-monitor crossover edge: the sender can span `monitors = ["HDMI-A-1", "DP-1"]` in config and the receiver unions any displays whose return edge lines up with the outermost edge (within 64 points of tolerance).

## 0.2.5 — 2026-03-18

### Added

- Display wake on input: the receiver declares user activity via `IOPMAssertionDeclareUserActivity` on every injected event so a Mac whose external display has slept via idle timeout wakes on the first crossover.

### Fixed

- Double-click tracking: per-button click counts within a 500 ms interval so double- and triple-clicks register correctly on macOS.

## 0.2.4 — 2026-03-10

### Fixed

- Cursor position on scaled Hyprland monitors. All cursor math now uses logical coordinates so HiDPI setups (2x scaling) place the pointer correctly on entry.

## 0.2.3 and earlier

Initial public releases. Bidirectional edge-based mouse/keyboard sharing between Hyprland and macOS, TCP transport, evdev keyboard grab, layer-shell mouse edge detection, adaptive heartbeat.
