# Installation

Styx is two binaries: the **receiver** runs on the Mac, the **sender** runs on the Linux machine. Install both, and keep them on the same version — they share a wire protocol and are upgraded together. Each side has one recommended path below; less common methods follow under **Alternatives**.

## Requirements

**Sender (Linux):**
- Hyprland compositor with wlr-layer-shell support
- Wayland development libraries (`libwayland-dev`, `wayland-protocols`)
- evdev development library (`libevdev-dev`)
- Rust toolchain
- User must be in the `input` group for evdev access (`sudo usermod -aG input $USER`, requires re-login)
- `wl-clipboard` (`wl-paste`, `wl-copy`) for clipboard sync

**Receiver (macOS):**
- macOS Ventura (13.0) or later, on Apple Silicon or Intel (a pre-built `arm64` receiver is published with each release; Intel builds from source)
- Rust toolchain
- Accessibility permission granted to the receiver app bundle

## Receiver (macOS)

The recommended method is the install script. macOS only grants Accessibility permission (required to inject input) to a stable, signed application identity, so the receiver must be installed as a code-signed `.app` bundle — the script handles that end to end.

**1. Create the signing certificate (once).** This gives the app a stable identity so the Accessibility grant survives rebuilds:

1. Open **Keychain Access**.
2. Go to **Keychain Access > Certificate Assistant > Create a Certificate**.
3. Name: `styx-cert`, Identity Type: **Self Signed Root**, Certificate Type: **Code Signing**.
4. Create the certificate.

If you skip this, the script falls back to ad-hoc signing, whose signature changes on every build — so you would have to re-grant Accessibility after each rebuild.

**2. Run the install script:**

```
./dist/macos/install.sh
```

It builds `styx-receiver` in release mode, creates `/Applications/Styx Receiver.app`, signs it with `styx-cert`, and installs a launchd agent that starts the receiver on login and restarts it on failure.

**3. Grant Accessibility permission:**

1. Open **System Settings > Privacy & Security > Accessibility**.
2. Click `+` and add `/Applications/Styx Receiver.app`.
3. Enable the toggle.

The receiver starts automatically on login. Logs are at `/tmp/styx-receiver.stderr.log`. To upgrade later, pull the repo and re-run the script — the stable `styx-cert` identity means you will not need to re-grant Accessibility.

<details>
<summary><strong>Alternatives (macOS)</strong></summary>

- **Homebrew formula.** A formula is maintained in-repo at `dist/homebrew/styx-receiver.rb`:

  ```
  brew install --formula ./dist/homebrew/styx-receiver.rb
  ```

  This installs the `styx-receiver` binary to Homebrew's prefix but does **not** create the `.app` bundle or launchd agent, so it does not autostart and cannot reliably hold the Accessibility grant. Use it only if you intend to run the receiver manually; the install script is the supported path for normal use.

- **Pre-built binary.** Each [release](https://github.com/ghreprimand/styx/releases) publishes an Apple Silicon (`arm64`) `styx-receiver`. It is a bare binary with the same `.app`/Accessibility caveats as the Homebrew formula. (No Intel `x86_64` macOS binary is published; build from source on Intel.)
</details>

## Sender (Linux)

Requires the Wayland, evdev, and clipboard dependencies listed under [Requirements](#requirements), plus a Rust toolchain.

**Arch Linux** — build and install the package, which provides `styx-sender`, the `styx-sender-gui` settings tool, and the systemd user service:

```
cd dist && makepkg -si
systemctl --user enable --now styx-sender
```

The GUI appears in application launchers as **Styx Sender**, or run `styx-sender-gui` directly.

**Other distributions** — build the binary, install it to the path the service expects, install the user service, and enable it:

```
cargo build --release -p styx-sender
sudo install -Dm755 target/release/styx-sender /usr/bin/styx-sender
mkdir -p ~/.config/systemd/user
cp dist/styx-sender.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now styx-sender
```

The bundled `styx-sender.service` runs `/usr/bin/styx-sender`; if you install the binary elsewhere, edit `ExecStart` to match.

<details>
<summary><strong>Alternatives (Linux)</strong></summary>

- **Run directly without a service** (for testing):

  ```
  cargo build --release -p styx-sender
  RUST_LOG=info ./target/release/styx-sender
  ```

- **`cargo install`** drops the binary in `~/.cargo/bin` but installs no systemd unit, so it will not autostart:

  ```
  cargo install --git https://github.com/ghreprimand/styx styx-sender
  ```

- **Pre-built binary.** Each [release](https://github.com/ghreprimand/styx/releases) publishes a Linux `x86_64` `styx-sender`; install it to `/usr/bin/styx-sender` and set up the service as in the "Other distributions" steps above.
</details>

## Next steps

Write a config file on each machine: see [Configuration](configuration.md). If something does not work, see [Troubleshooting](troubleshooting.md).
