# Styx

Share one keyboard and mouse between a [Hyprland](https://hyprland.org/) Linux machine and a Mac. Push the cursor past the edge of your Linux screen and it appears on the Mac.

- Moves between machines at the screen edge, including across stacked, scaled and rotated monitors
- Syncs text, rich text and images between both clipboards
- Releases held keys and reconnects by itself when the connection drops

Input goes one way, from Linux to the Mac. The clipboard syncs both ways.

> **Styx traffic is not encrypted.** Use it on a network you trust, and restrict who can connect. See [Security](#security).

## Choose an edition

| Edition | Use it for | Source | Release |
|---------|------------|--------|---------|
| **Standard** | A Hyprland machine controlling a Mac | [`main`](https://github.com/ghreprimand/styx/tree/main) | [`v0.5.10`](https://github.com/ghreprimand/styx/releases/tag/v0.5.10) |
| **Relay** | Controlling another Linux machine, or a chain such as Linux → Mac → Linux laptop | [`feat/hybrid-relay`](https://github.com/ghreprimand/styx/tree/feat/hybrid-relay) | [`relay-v0.5.10`](https://github.com/ghreprimand/styx/releases/tag/relay-v0.5.10) |

Install one edition per machine, because both use the same program and service names. For Relay, follow the [Relay setup guide](https://github.com/ghreprimand/styx/blob/feat/hybrid-relay/docs/relay-setup.md). The rest of this page covers the standard edition.

## Quick start

You need Hyprland on the Linux machine, macOS 13 or later on the Mac, and a Rust toolchain on both. See [Installation](docs/installation.md) for all requirements and other install methods. Install the same version on both machines.

**1. On the Mac,** create a signing certificate once, following [these steps](docs/installation.md#receiver-macos), so that updates keep their Accessibility permission. Then clone this repo and run:

```
./dist/macos/install.sh
```

Allow **Styx Receiver** under **System Settings > Privacy & Security > Accessibility**.

**2. On Linux,** add yourself to the `input` group, then log out and back in:

```
sudo usermod -aG input $USER
```

On Arch, clone this repo and build the package. For other distributions, see [Installation](docs/installation.md#sender-linux).

```
cd dist && makepkg -si
```

**3. Write `~/.config/styx/config.toml` on each machine.** Replace the example addresses with your own, and reserve them on your router so they don't change.

On Linux, get the monitor name from `hyprctl monitors`:

```toml
[sender]
receiver_host = "192.168.1.100"      # the Mac
receiver_port = 4242
monitor = "DP-1"
edge = "left"                        # the side facing the Mac
```

On the Mac, get its address from `ipconfig getifaddr en0`:

```toml
[receiver]
listen_hosts = ["192.168.1.100"]     # this Mac
allowed_senders = ["192.168.1.12"]   # the Linux machine
listen_port = 4242
return_edge = "right"                # the side facing Linux
```

**4. Start both.** On the Mac:

```
launchctl kickstart -k gui/$(id -u)/com.ghreprimand.styx-receiver
```

On Linux:

```
systemctl --user enable --now styx-sender
```

Move the cursor to the edge you chose. To come back, move to the Mac's return edge.

## Security

Anyone who can watch your network traffic can read what you type and copy. Anyone who can connect to the receiver can control the Mac. Styx is meant for a trusted home network.

Set both of these on the Mac, as in the example above:

- **`listen_hosts`** makes the receiver listen only on your home addresses, so it is not exposed on public Wi-Fi.
- **`allowed_senders`** rejects every device except the ones you list.

If you don't trust the network itself, run Styx through a VPN such as WireGuard. See the [security model](docs/security.md) for details and for how to report a vulnerability.

## Limitations

- The sender supports Hyprland only. Other compositors with wlr-layer-shell are untested.
- The Mac's own keyboard and mouse cannot control Linux.
- Rich text copied on the Mac arrives on Linux as plain text.
- Images are limited to 32 MiB and plain text to 1 MiB.

## Documentation

| Guide | Contents |
|-------|----------|
| [Installation](docs/installation.md) | Requirements, all install methods, updating |
| [Configuration](docs/configuration.md) | Every option for both machines |
| [Sender GUI](docs/sender-gui.md) | The settings app for Linux |
| [Troubleshooting](docs/troubleshooting.md) | Common problems and fixes |
| [Security](docs/security.md) | Threat model and hardening |
| [How it works](docs/how-it-works.md) | Architecture, cursor mapping, design decisions |
| [Clipboard sync](docs/clipboard-sync.md) | Formats, limits and sync rules |
| [Wire protocol](docs/protocol.md) | Message format, for writing a compatible client |
| [Changelog](CHANGELOG.md) | What changed in each release |

## Why Styx?

Styx was written when Hyprland had no InputCapture support, which tools such as Deskflow need to detect the screen edge. Hyprland added it in 0.56, so [Deskflow](https://github.com/deskflow/deskflow) is now worth considering, especially if you need Windows or other desktops. [lan-mouse](https://github.com/feschber/lan-mouse) also runs on many platforms.

Styx stays deliberately small: one direction, one job, and TCP so that key releases are never lost in transit. The original comparison is in the [research notes](docs/kvm-software.md).

## License and credits

GPL-3.0-or-later. See [LICENSE](LICENSE).

The edge detection approach comes from [lan-mouse](https://github.com/feschber/lan-mouse) by Ferdinand Schober, and the Wayland capture code (`styx-sender/src/capture.rs`) is derived from it under GPL-3.0.
