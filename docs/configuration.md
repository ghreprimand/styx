# Configuration

Create `~/.config/styx/config.toml` on each machine. A full example is at [`dist/config.toml.example`](../dist/config.toml.example). Two values are setup-specific: the Mac's LAN IP (find it with `ipconfig getifaddr en0` on the Mac) and the Hyprland output name of your crossover monitor (find it with `hyprctl monitors` on Linux).

## Sender (Linux)

```toml
[sender]
receiver_host = "192.168.1.100"
# or, if the Mac has multiple IPs (ethernet + wifi):
# receiver_hosts = ["192.168.1.100", "192.168.1.101"]
receiver_port = 4242
monitor = "DP-1"
# or, for a crossover edge spanning multiple stacked monitors:
# monitors = ["HDMI-A-1", "DP-1"]
edge = "left"
```

| Option | Description |
|--------|-------------|
| `receiver_host` | IP address of the Mac on the local network |
| `receiver_hosts` | (optional) list of IP addresses to try in order, e.g. `["192.168.1.100", "192.168.1.101"]`. Use this when the Mac has multiple network interfaces (ethernet + wifi). At least one of `receiver_host` or `receiver_hosts` must be set. |
| `receiver_port` | TCP port the receiver is listening on (required; 4242 is conventional and matches `dist/config.toml.example`) |
| `monitor` | Hyprland output name where the edge surface is placed (from `hyprctl monitors`). Use this for a single-monitor crossover edge. |
| `monitors` | (optional) list of Hyprland output names whose `edge` sides together form one virtual crossover edge, e.g. `["HDMI-A-1", "DP-1"]` for two stacked displays sharing a left edge. Exactly one of `monitor` or `monitors` must be set. |
| `edge` | Which side of the monitor(s) triggers capture: `left`, `right`, `top`, `bottom`. Shared by every entry in `monitors`. |
| `keyboard_device` | (optional) evdev device path to capture only that keyboard. If omitted, captures every keyboard in `/dev/input/by-id/` and picks up keyboards connected later |

### Heartbeat

The optional `[sender.heartbeat]` section controls how quickly the sender notices a dead connection. The defaults suit a normal LAN.

| Option | Default | Description |
|--------|---------|-------------|
| `active_interval_ms` | `1000` | Time between heartbeats while controlling the Mac |
| `idle_interval_ms` | `5000` | Time between heartbeats otherwise |
| `miss_threshold` | `3` | Unanswered heartbeats allowed before reconnecting |

Each heartbeat gets a full interval to be answered. With the defaults, a dead connection is detected within about 4 seconds while active and 20 seconds while idle.

## Receiver (macOS)

```toml
[receiver]
# Either listen_host (single address) or listen_hosts (array) must be set:
listen_host = "0.0.0.0"
# Recommended for laptops that travel: bind only to DHCP-reserved home IPs.
# Receiver exits cleanly when none of them match a live interface, so the
# service does not expose itself on public networks.
# listen_hosts = ["192.168.1.10", "192.168.1.11"]
# Restrict which peers can connect, by source IP. Rejects every other
# peer at accept time, before any bytes are read. Combine with
# listen_hosts for full coverage against both public-network exposure
# and hostile peers on the home LAN.
# allowed_senders = ["192.168.1.12"]
listen_port = 4242
return_edge = "right"
# swap_alt_cmd = true
```

| Option | Description |
|--------|-------------|
| `listen_host` | Address to bind (use `0.0.0.0` for all interfaces). Kept for backward compatibility with 0.3.x/0.4.x configs. |
| `listen_hosts` | (recommended, 0.5.0+) List of addresses to bind. Receiver attempts each, binds every one that matches a live interface, and exits cleanly if none bind. Use this to restrict exposure to home networks only. |
| `allowed_senders` | (recommended, 0.5.1+) List of peer IPs permitted to connect. Any connection whose peer IP is not on this list is rejected at accept time, before any styx events are read. Leave empty to accept every peer (legacy behaviour). |
| `listen_port` | TCP port to listen on (required; 4242 is conventional and must match the sender's `receiver_port`) |
| `return_edge` | Which display edge faces the Linux machine: `left`, `right`, `top`, `bottom` (default: `right`) |
| `swap_alt_cmd` | (optional) Swap Alt and Super so physical key positions match the macOS Control/Option/Command layout (default: `false`) |

See [Security](security.md) for the threat model behind `listen_hosts` + `allowed_senders` and which attacks each layer covers.

The sender settings can also be edited with a small GTK app: see [Sender GUI](sender-gui.md).
