# How It Works

Styx has two binaries: a **sender** that runs on the Linux machine and a **receiver** that runs on the Mac. Both machines must be on the same local network.

The sender creates a 1-pixel invisible surface on the configured screen edge using the wlr-layer-shell Wayland protocol. When the cursor enters this surface, the sender grabs the keyboard via evdev (directly from the kernel input subsystem, bypassing the compositor) and begins forwarding mouse and keyboard events to the receiver over TCP.

The receiver injects these events into macOS using the Core Graphics accessibility APIs. When the cursor hits the configured return edge of the Mac's display, the receiver signals the sender to release the grab and warp the cursor back to the Linux machine.

The receiver tracks per-button click counts within a 500 ms interval so double- and triple-clicks register correctly on macOS. It also declares user activity on every injected event, so a Mac whose external display has gone to sleep via idle timeout wakes on the first crossover input -- synthesized `CGEvent` posts alone do not wake a slept display.

TCP eliminates the stuck key problem entirely. Delivery is guaranteed by the kernel -- no dropped events, no acknowledgment protocol needed. For HID events on a LAN, the latency difference between TCP and UDP is imperceptible.

Text, rich text and PNG images are synced between both clipboards over the same connection. See [Clipboard sync](clipboard-sync.md).

```
Linux (sender)                            Mac (receiver)
+-----------------+                      +-----------------+
| layer-shell     |   TCP connection     | macOS           |
| edge detection  | ------------------> | CGEvent         |
| (mouse only)    |   key/mouse events  | injection       |
|                 |                      |                 |
| evdev capture   |                      |                 |
| (keyboard grab) | <------------------ | edge detection  |
|                 |   return signal     | (position check)|
| Hyprland IPC    |                      |                 |
| (pointer warp)  |                      |                 |
+-----------------+                      +-----------------+
```

## Cursor Position Mapping

When the cursor crosses between machines, styx maps the vertical position proportionally based on pixel distance from the bottom of each monitor. Both monitors are treated as bottom-aligned:

- Cursor at the **bottom** of either monitor crosses to the **bottom** of the other.
- Cursor at the **top** of a shorter monitor crosses to the proportional height on the taller one.

For example, if the Mac display is 956 logical points tall and the Linux monitor is 1920 pixels tall (portrait), the Mac's full height maps to the bottom half of the Linux monitor. Crossing at the top of the Mac places the cursor roughly halfway up the Linux monitor.

After the first successful round-trip, the sender learns the receiver's screen height and blocks crossover above that height on the Linux monitor. This prevents the cursor from crossing into a region that has no corresponding position on the Mac.

Portrait (rotated) monitors are handled automatically -- styx accounts for Hyprland's monitor transform when computing cursor positions. Scaled (HiDPI) Linux monitors are also handled automatically -- all cursor math uses logical coordinates, consistent with Hyprland's `scale` setting.

A crossover edge can span multiple stacked monitors on either side. On the sender, list them as `monitors = [...]` and styx creates one layer surface per monitor, treating their unioned Y (or X) range as a single virtual edge. On the receiver, any displays whose own return edge lines up with the outermost edge (within 64 points of tolerance) are unioned the same way, so a portrait monitor stacked above a laptop display both participate in the crossover. Cursor positions map 1:1 between the combined sender and receiver edges, and the receiver places the cursor on whichever specific display contains the target Y (or X) -- falling back to the nearest display if the target lands in a gap between stacked monitors.

## Design Decisions

- **TCP, not UDP.** Eliminates stuck keys. TCP guarantees delivery and ordering. The sub-millisecond latency penalty on a LAN is imperceptible for HID events.
- **evdev for keyboard, layer-shell for mouse.** The layer-shell surface detects when the cursor hits the edge. Keyboard capture uses evdev with an exclusive grab, which reads directly from the kernel and avoids the event delivery issues in lan-mouse's layer-shell keyboard forwarding.
- **No encryption by default.** Both machines are on the same trusted network. TLS can be added later without the cross-platform pain of DTLS.
- **Unidirectional input, bidirectional clipboard.** The Linux machine is always the sender for mouse and keyboard; the Mac is always the receiver. Clipboard content flows both ways over the same TCP connection.
- **Adaptive heartbeat.** 1-second interval during active capture, 5-second interval when idle. Three unanswered heartbeats trigger disconnect and key release. Each one gets a full interval to be answered, so worst-case detection is about 4 seconds during active use and 20 seconds when idle.
- **Release all keys on disconnect.** Both sides track held keys and release everything immediately when the connection drops.
- **Bottom-aligned cursor mapping.** Monitors of different heights are treated as bottom-aligned. The wire protocol sends the pixel distance from the bottom and the source monitor's height, so each side can map proportionally without needing to know the other's resolution in advance.
- **Proactive clipboard sync on macOS.** The receiver polls `NSPasteboard.changeCount` at 10 Hz rather than reading the pasteboard only when the user crosses. `changeCount` is a monotonic integer the pasteboard server bumps on every mutation, so the poll is cheap when nothing has changed. Reading proactively means the Linux side already has the latest content by the time the cursor crosses, and avoids a race where the pasteboard has not yet settled (e.g. lazy text providers in terminals) when the edge-cross read fires.
- **Image-first clipboard preference.** When both image and text are on the source clipboard, the image wins. Text is the fallback. This matches how macOS and most Linux apps present compound clipboards.
- **Cancellation-safe frame reader.** The TCP frame reader accumulates bytes in a persistent buffer and only emits complete events, so the outer `tokio::select!` can cancel the recv future mid-frame (e.g. when a heartbeat tick fires during a large image transfer) without losing bytes or desynchronising the stream.
- **Grab suppression during compositor contention.** If Hyprland starts pulling the pointer grab back from the sender in a rapid loop (possible when the Mac receiver is restarting and the user's cursor is parked on the edge surface), the sender arms an exponential-backoff cooldown (300 ms, 1 s, 5 s, 30 s) that silences the Wayland `Enter` handler so the compositor cannot drag the sender into a tight lock/unlock cycle. Prevents the input-starvation scenario where the keyboard appeared to drop events for ~10 seconds at a time.

## Project Structure

```
styx-proto/      Wire protocol: event types, binary encoding, TCP framing,
                 cancellation-safe FrameReader
styx-keymap/     evdev to macOS keycode translation
styx-sender/     Linux binary: layer-shell capture, evdev grab, Hyprland IPC,
                 wl-clipboard integration
styx-receiver/   macOS binary: CGEvent injection, edge detection, TCP server,
                 NSPasteboard integration and changeCount poll
dist/            PKGBUILD, systemd service, launchd plist, install scripts
docs/            Long-form design notes: security model, wire protocol
                 reference, clipboard sync, KVM history
```
