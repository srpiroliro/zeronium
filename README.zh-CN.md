# Zeronium

在本地管理你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx），也可以打开多设备同步。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Zeronium 桌面应用](docs/media/readme/app-screenshot.jpg)

## 桌面应用

从 [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) 下载对应平台的最新版本：

- **macOS**（Apple 芯片，macOS 13+）— `zeronium-<version>-macos-arm64.dmg`
- **Windows** — `zeronium-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeronium-<version>-linux-<arch>.tar.gz`，解压后运行里面的 `install.sh`

不用账号，也不用联网，会话就存在这台设备上。桌面应用基于 [zgx](https://zgx.zeron.sh) 构建（原生 Rust 与支持热重载的 Luau 界面，支持插件、模板和主题）。

## 无界面运行（CLI）

适用于服务器等没有显示器的机器。可从 [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) 下载 Linux 安装包并运行 `install.sh`，或使用 `cargo build --release -p zeronium` 从源码编译。

```bash
zeronium status      # 查看本地/P2P 状态与引擎状态
zeronium daemon start|stop|restart|status
```

## 多设备同步（直连 P2P）

通过局域网或 Tailscale 直接配对设备（mTLS QUIC / TLS over TCP，无需中心服务器或账号）：

```bash
zeronium pair                    # 生成一次性配对链接 / 二维码
zeronium peer add <pairing-uri>  # 直接配对另一台设备
zeronium peer list
```

已配对的设备可以读写彼此工作区里的文件，因此只配对你信任的设备。本地会话不会上传至任何第三方服务器。

## 赞助

感谢 [The Context Company](https://www.thecontextcompany.com/) 对 Zeronium 的赞助。你也可以[通过 GitHub 成为赞助者](https://github.com/sponsors/srpiroliro)，资助 Zeronium 的开发。

---

想参与开发，或者好奇它怎么跑起来的？[Ask DeepWiki](https://deepwiki.com/srpiroliro/zeronium)，阅读 [ARCHITECTURE.md](ARCHITECTURE.md)，或查看 [CONTRIBUTORS.md](CONTRIBUTORS.md) 和 [apps/zgx/README.md](apps/zgx/README.md)。

采用 [MIT License](LICENSE)。
