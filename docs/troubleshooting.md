# Troubleshooting

## Cursor doesn't appear on Mac after crossing

- Check that Accessibility permission is granted to `Styx Receiver.app` (not to a terminal or bare binary).
- Check logs: `tail -f /tmp/styx-receiver.stderr.log`. The line `accessibility: granted` should appear at startup. If it says `NOT GRANTED`, re-add the app in System Settings.
- If you rebuilt the receiver, you may need to remove and re-add the Accessibility entry (especially with ad-hoc signing).

## Receiver doesn't start on login

- Verify the launchd agent is loaded: `launchctl print gui/$(id -u)/com.ghreprimand.styx-receiver` (this is the label the install script registers; confirm it against `~/Library/LaunchAgents/`).
- Re-run `./dist/macos/install.sh` to reinstall.

## Connection drops repeatedly

- Both sides must be on the same protocol version. Rebuild and restart both sender and receiver after pulling updates. 0.3.x and 0.4.x are wire-incompatible; upgrade both sides together.
- Check for duplicate sender instances: `pgrep -c styx-sender` should return 1.
- If you see `payload too large:` warnings in `journalctl --user -u styx-sender`, verify both sides are 0.4.0 or newer; 0.3.x used a 16-bit length prefix that 0.4.x misinterprets as the first half of a much larger frame.

## Cursor position is wrong on portrait monitors

- Styx accounts for Hyprland monitor transforms (90/270 rotation). If positions are still wrong, check that `hyprctl -j monitors` shows the correct `transform` value for your portrait monitor.

## Keys trigger wrong shortcuts on Mac

- By default, Linux Left Alt maps to macOS Option and Linux Super maps to macOS Command. Set `swap_alt_cmd = true` in the receiver config to swap these so the physical key positions match the standard macOS layout (Super becomes Option, Alt becomes Command).

## Clipboard sync misses very recent copies

- The macOS receiver polls `NSPasteboard.changeCount` at 10 Hz, so worst-case latency between Cmd+C and the content being available on Linux is about 100 ms. If you cross over faster than that, the clipboard from *before* the copy may paste on Linux. Wait a beat after Cmd+C.
- The Linux-to-Mac direction fires on crossover, so Ctrl+C on Linux is synced the instant you hit the edge. No wait required.

## Keyboard input drops for several seconds at a time

- Check `journalctl --user -u styx-sender` for an `ERROR`-level line containing `pointer grab contention`. This indicates Hyprland and the sender are fighting over the pointer grab; the sender's exponential backoff limits how long this can persist (capped at 30 s per cycle) but does not prevent it. Usually triggered by the Mac receiver being down or restarting while the cursor is parked on the edge surface. Restart the receiver (or move the cursor away from the edge) to resolve.
