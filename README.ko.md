# Zeronium

코딩 에이전트(Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx)를 기본적으로 로컬에서 관리하고, 필요하면 여러 기기 간 동기화도 사용할 수 있습니다.

*[English](README.md) | [简体中文](README.zh-CN.md) | 한국어 | [日本語](README.ja.md) | [Español](README.es.md)*

![Zeronium 데스크톱 앱](docs/media/readme/app-screenshot.jpg)

## 데스크톱 앱

[GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest)에서 플랫폼에 맞는 최신 버전을 내려받으세요.

- **macOS** (Apple Silicon, macOS 13+) — `zeronium-<version>-macos-arm64.dmg`
- **Windows** — `zeronium-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeronium-<version>-linux-<arch>.tar.gz`의 압축을 풀고 안에 있는 `install.sh` 실행

계정이나 네트워크 연결이 필요 없으며, 세션은 사용 중인 기기에 저장됩니다. 데스크톱 앱은 [zgx](https://zgx.zeron.sh)(플러그인, 템플릿, 테마를 지원하는 네이티브 Rust + 핫 리로드 Luau UI)로 빌드되었습니다.

## 헤드리스 실행 (CLI)

서버처럼 디스플레이가 없는 머신용입니다. [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest)에서 Linux 패키지를 내려받아 `install.sh`를 실행하거나 `cargo build --release -p zeronium`으로 직접 빌드하세요.

```bash
zeronium status      # 로컬/P2P 모드와 엔진 상태 확인
zeronium daemon start|stop|restart|status
```

## 여러 기기 간 동기화 (직접 P2P)

중앙 서버나 계정 없이 LAN 또는 Tailscale을 통해 기기를 직접 페어링(mTLS QUIC / TLS over TCP)할 수 있습니다.

```bash
zeronium pair                    # 일회용 페어링 URI / QR 코드 생성
zeronium peer add <pairing-uri>  # 다른 기기를 직접 페어링
zeronium peer list
```

페어링된 기기끼리는 서로의 워크스페이스 파일을 읽고 쓸 수 있으므로 신뢰하는 기기만 페어링하세요. 로컬 세션은 제3자 서버로 업로드되지 않습니다.

## 후원

Zeronium을 후원해 주신 [The Context Company](https://www.thecontextcompany.com/)에 감사드립니다. [GitHub에서 후원자가 되어](https://github.com/sponsors/srpiroliro) Zeronium 개발을 지원하실 수도 있습니다.

---

개발에 참여하고 싶거나 동작 방식이 궁금하다면 [Ask DeepWiki](https://deepwiki.com/srpiroliro/zeronium), [ARCHITECTURE.md](ARCHITECTURE.md), [CONTRIBUTORS.md](CONTRIBUTORS.md), [apps/zgx/README.md](apps/zgx/README.md)를 확인하세요.

[MIT License](LICENSE)로 배포됩니다.
