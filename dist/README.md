# Packaging

Releases ship the **zgx** desktop app (`apps/zgx`, built with `--features beta`)
alongside `zeronium-engine` built from the same commit (`.github/workflows/release.yml`
→ `.github/workflows/zgx-build.yml`). Each platform packages `ui/` and
`plugins-builtin/` beside the binary so templates inherit from Zeronium's scripts.
The engine must be built with `LUAU_CXXFLAGS=-DNDEBUG` (release scripts refuse
an engine compiled with Luau asserts).

## Linux

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeronium --bin zeronium-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/zeronium-engine" \
  scripts/package-linux.sh
```

Produces `target/package/zeronium-<version>-linux-<arch>.tar.gz` containing:

- `zeronium` — the ZGX desktop app and CLI dispatcher (`zeronium headless` and other
  engine subcommands hand off to `zeronium-engine` beside it)
- `zeronium-engine` — the background engine binary
- `ui/` and `plugins-builtin/` — Zeronium's Luau interface and built-in plugins
- `zeronium.desktop` — XDG desktop entry template (`Exec=zeronium` for packagers;
  the installers rewrite `Exec`, `TryExec`, and `Icon` to absolute paths under
  `~/.zeronium/app/current`, since `~/.local/bin` is often not on a desktop
  session's `PATH`)
- `zeronium.png` — 1024×1024 Zeronium app icon (`scripts/make-app-icons.py`)
- `install.sh` — installs into `~/.zeronium/app/<version>` behind a `current`
  symlink (the curl installer's layout, which the in-app updater manages),
  links `~/.local/bin/zeronium` to it, and writes the desktop entry and icon under
  `$XDG_DATA_HOME` (default `~/.local/share`). The curl installer does the same
  from the extracted tarball; `scripts/test-linux-desktop-entry.sh` checks both

Without `ZGX_VERSION` / `ZGX_ENGINE`, `scripts/package-linux.sh` packages the
standalone `apps/zeronium` CLI/engine binaries (`PROFILE=debug` for a fast CI
smoke package).

## macOS

Requires a macOS host (Apple silicon, macOS 13+ minimum) and **Zig 0.16**
(`brew install zig@0.16`, for Ghostty terminals in `apps/zgx`):

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeronium --bin zeronium-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/zeronium-engine" \
  scripts/package-zgx-macos.sh
```

Produces, under `target/package-zgx/`:

- `Zeronium.app` — with `Contents/MacOS/zeronium` (the ZGX app),
  `Contents/MacOS/Zeronium Engine` (the engine helper), and
  `Contents/Resources/{ui,plugins-builtin,zeronium.icns,Assets.car,licenses}`
- `zeronium-<version>-macos-<arch>.dmg` — distributable disk image
- `zeronium-<version>-macos-<arch>-app.tar.gz` — auto-updater archive

The script runs `scripts/macos-app-icon.sh` (`Assets.car` from
`dist/macos/Zeronium.icon` on Xcode 26+, plus `zeronium.icns` from
`dist/macos/icon-1024.png`), ad-hoc signs by default, and signs/notarizes when
`CODESIGN_IDENTITY` and `NOTARY_KEY_PATH` / `NOTARY_KEY_ID` / `NOTARY_ISSUER_ID`
are set.

## Windows

Requires Inno Setup 6 (`winget install JRSoftware.InnoSetup`):

```powershell
$env:LUAU_CXXFLAGS = '-DNDEBUG'
cargo build --release --locked -p zeronium --bin zeronium
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
./scripts/package-windows.ps1 `
  -ReleasesUrl https://zeronium.sh/releases `
  -ZgxVersion $version `
  -ZgxEngine "$PWD\target\release\zeronium.exe"
```

Produces, under `target/package/`:

- `zeronium-<version>-windows-<arch>-setup.exe` — the per-user installer built
  from `dist/windows/zeronium.iss` with Inno Setup 6
- `zeronium-<version>-windows-<arch>.zip` — the portable package containing
  `zeronium.exe`, `zeronium-update.json`, and `beta\<version>\{ui,plugins-builtin,engine\zeronium.exe}`
- `zeronium-<version>-windows-<arch>.exe` — the standalone executable for legacy
  in-place updaters (on first run it fetches the matching zip to populate its
  version folder; omitted on beta builds)

Omitting `-ZgxVersion` / `-ZgxEngine` packages the standalone `apps/zeronium`
CLI/engine binary (exercised by Windows CI installer/CLI smoke tests via
`scripts/test-windows-installer.ps1`).
