# Zeronium

Control your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) locally by default, with optional multi-device sync.

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Zeronium desktop app](docs/media/readme/app-screenshot.jpg)

## Desktop app

Download the latest release for your platform from [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeronium-<version>-macos-arm64.dmg`
- **Windows** — `zeronium-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeronium-<version>-linux-<arch>.tar.gz`, then run its `install.sh`

No account or network connection is needed; sessions stay on your device. The desktop app is built on [zgx](https://zgx.zeron.sh) (native Rust with a hot-reloading Luau UI supporting plugins, templates, and themes).

## Headless (CLI)

For servers and other machines without a display, such as a VPS that keeps agents running after you close your laptop. Download the Linux tarball from [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) and run its `install.sh`, or build from source with `cargo build --release -p zeronium`.

```bash
zeronium status      # local/P2P mode and engine status
zeronium daemon start|stop|restart|status
```

## Multi-device sync (direct P2P)

Pair devices directly over LAN or Tailscale (mTLS QUIC / TLS-over-TCP, with zero central servers or accounts):

```bash
zeronium peer nearby             # Zeronium devices on this network
zeronium peer listen             # on a machine with no window: show incoming pairing codes
zeronium peer pair <device>      # pair with one on this network: type the code it shows
zeronium pair                    # print a one-time pairing URI / QR code (any network)
zeronium peer add <pairing-uri>  # pair another machine directly
zeronium peer list
```

Projects, and the sidebar's profiles and sections, from the command line (profiles and sections are shared by every paired device):

```bash
zeronium project add ~/code/app [--device <name>]   # a folder, on this device or another
zeronium project bot "Research"                     # a project Zeronium keeps
zeronium profile create Work app api                # a profile with projects (on every device that has them)
zeronium profile add Work docs --device laptop
zeronium section create Today <chat>…
```

Paired devices can read and write each other's workspace files and run agents remotely, so only pair devices you trust. Existing local sessions are never uploaded to any third-party server.

## Sponsors

Thank you to [The Context Company](https://www.thecontextcompany.com/) for sponsoring Zeronium. You can help fund Zeronium's development too by [becoming a sponsor on GitHub](https://github.com/sponsors/srpiroliro).

---

Developing or curious how it works? [Ask DeepWiki](https://deepwiki.com/srpiroliro/zeronium), read [ARCHITECTURE.md](ARCHITECTURE.md), or see [CONTRIBUTORS.md](CONTRIBUTORS.md) and [apps/zgx/README.md](apps/zgx/README.md).

Licensed under the [MIT License](LICENSE).
