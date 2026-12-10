# Zeronium

コーディングエージェント（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx）をデフォルトではローカルで管理し、必要に応じて複数デバイス間で同期することもできます。

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | 日本語 | [Español](README.es.md)*

![Zeronium デスクトップアプリ](docs/media/readme/app-screenshot.jpg)

## デスクトップアプリ

[GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) から、お使いのプラットフォーム向けの最新版をダウンロードしてください。

- **macOS**（Apple Silicon、macOS 13 以降）— `zeronium-<version>-macos-arm64.dmg`
- **Windows** — `zeronium-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeronium-<version>-linux-<arch>.tar.gz` を展開し、中の `install.sh` を実行

アカウントもネットワーク接続も不要で、セッションはお使いのデバイスに保存されます。デスクトップアプリは [zgx](https://zgx.zeron.sh)（プラグイン・テンプレート・テーマに対応したネイティブ Rust ＋ ホットリロード対応 Luau UI）で構築されています。

## ヘッドレス実行（CLI）

サーバーなど、ディスプレイのないマシン向けです。[GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) から Linux 向けパッケージをダウンロードして `install.sh` を実行するか、`cargo build --release -p zeronium` でビルドできます。

```bash
zeronium status      # ローカル/P2P モードとエンジンの状態を確認
zeronium daemon start|stop|restart|status
```

## 複数デバイス間の同期（直接 P2P）

中央サーバーやアカウントなしで、LAN または Tailscale 経由でデバイス同士を直接ペアリング（mTLS QUIC / TLS over TCP）できます。

```bash
zeronium pair                    # ペアリング用 URI / QR コードを生成
zeronium peer add <pairing-uri>  # 別のデバイスを直接ペアリング
zeronium peer list
```

ペアリングしたデバイスは互いのワークスペースのファイルを読み書きできるため、信頼できるデバイスのみをペアリングしてください。ローカルセッションが外部サーバーへアップロードされることはありません。

## スポンサー

Zeronium をスポンサーしてくださっている [The Context Company](https://www.thecontextcompany.com/) に感謝します。[GitHub でスポンサーになって](https://github.com/sponsors/srpiroliro) Zeronium の開発を支援することもできます。

---

開発に参加したい方や仕組みが気になる方は、[Ask DeepWiki](https://deepwiki.com/srpiroliro/zeronium)、[ARCHITECTURE.md](ARCHITECTURE.md)、[CONTRIBUTORS.md](CONTRIBUTORS.md)、[apps/zgx/README.md](apps/zgx/README.md) をご覧ください。

[MIT License](LICENSE) のもとで公開されています。
