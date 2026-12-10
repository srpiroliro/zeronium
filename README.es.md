# Zeronium

Controla tus agentes de programación (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) de forma local por defecto, con sincronización opcional entre varios dispositivos.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

![App de escritorio de Zeronium](docs/media/readme/app-screenshot.jpg)

## App de escritorio

Descarga la última versión para tu plataforma desde [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeronium-<version>-macos-arm64.dmg`
- **Windows** — `zeronium-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeronium-<version>-linux-<arch>.tar.gz` y luego ejecuta el `install.sh` que incluye

No necesitas cuenta ni conexión a internet; las sesiones se quedan en tu dispositivo. La app de escritorio está construida sobre [zgx](https://zgx.zeron.sh) (Rust nativo con interfaz Luau de recarga en caliente, plugins, plantillas y temas).

## Modo headless (CLI)

Para servidores y otras máquinas sin pantalla, como un VPS que mantiene los agentes en ejecución después de cerrar tu portátil. Descarga el paquete de Linux desde [GitHub Releases](https://github.com/srpiroliro/zeronium/releases/latest) y ejecuta su `install.sh`, o compílalo desde el código fuente con `cargo build --release -p zeronium`.

```bash
zeronium status      # estado del motor y modo local/P2P
zeronium daemon start|stop|restart|status
```

## Sincronización entre dispositivos (P2P directo)

Empareja tus dispositivos directamente por red local o Tailscale (mTLS QUIC / TLS sobre TCP, sin servidores centrales ni cuentas):

```bash
zeronium pair                    # genera un enlace/QR de emparejamiento
zeronium peer add <pairing-uri>  # empareja otro dispositivo directamente
zeronium peer list
```

Los dispositivos emparejados pueden leer y escribir los archivos del espacio de trabajo de los demás, así que empareja solo dispositivos de confianza. Las sesiones locales nunca se suben a servidores de terceros.

## Patrocinadores

Gracias a [The Context Company](https://www.thecontextcompany.com/) por patrocinar Zeronium. Tú también puedes ayudar a financiar el desarrollo de Zeronium [convirtiéndote en patrocinador en GitHub](https://github.com/sponsors/srpiroliro).

---

¿Quieres contribuir o te interesa saber cómo funciona? [Pregúntale a DeepWiki](https://deepwiki.com/srpiroliro/zeronium), lee [ARCHITECTURE.md](ARCHITECTURE.md) o consulta [CONTRIBUTORS.md](CONTRIBUTORS.md) y [apps/zgx/README.md](apps/zgx/README.md).

Publicado bajo la [licencia MIT](LICENSE).
