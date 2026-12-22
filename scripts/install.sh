#!/usr/bin/env bash
# Install (or reinstall) Zeronium from its GitHub release, on macOS or Linux.
#
#   curl -fsSL https://github.com/srpiroliro/zeronium/releases/latest/download/install.sh | bash
#   curl -fsSL https://github.com/srpiroliro/zeronium/releases/latest/download/install.sh | bash -s -- --headless
#
# macOS: Zeronium.app in /Applications (~/Applications when that isn't writable).
# Linux: ~/.zeronium/app/current, with `zeronium` in ~/.local/bin. --headless
#   (the default without a display) makes `zeronium` the engine and runs it as
#   the `zeronium.service` systemd --user unit.
# Once installed, Zeronium updates itself from new releases (the update button,
# or a remote device's row, in the app). This script is only for the first time,
# or to repair an install.
#
# Options:
#   --version X.Y.Z    that release instead of the newest
#   --headless         Linux: engine only, as a service
#   --desktop          Linux: the desktop app (the default with a display)
#   --no-service       Linux, headless: leave the systemd unit alone
#   --migrate-staging  macOS: move the data of Zeronium run from a checkout
#                      (~/.zeronium-staging) to the app's (~/.zeronium), keeping a backup
#   --no-open          macOS: don't open the app afterwards
set -euo pipefail

REPO="srpiroliro/zeronium"
BUNDLE_ID="sh.zeronium.app"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*" >&2; }
warn() { printf '\033[1;33mwarning:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

VERSION="" MODE="" SERVICE=1 MIGRATE=0 OPEN=1
while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || die "--version needs a version"; VERSION="${2#v}"; shift ;;
    --version=*) VERSION="${1#--version=}"; VERSION="${VERSION#v}" ;;
    --headless) MODE=headless ;;
    --desktop) MODE=desktop ;;
    --no-service) SERVICE=0 ;;
    --migrate-staging) MIGRATE=1 ;;
    --no-open) OPEN=0 ;;
    -h | --help) sed -n '2,25p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
  shift
done

for tool in curl tar uname mktemp; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is required"
done

OS="$(uname -s)"
ARCH="$(uname -m)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

FEED="${ZERONIUM_RELEASES_URL:-}"
if [ -n "$FEED" ]; then
  BASE="${FEED%/}"
  CURL=(curl -fsSL --retry 3)
elif [ -n "$VERSION" ]; then
  BASE="https://github.com/$REPO/releases/download/v$VERSION"
  CURL=(curl -fsSL --retry 3 --proto '=https' --tlsv1.2)
else
  BASE="https://github.com/$REPO/releases/latest/download"
  CURL=(curl -fsSL --retry 3 --proto '=https' --tlsv1.2)
fi
fetch() { "${CURL[@]}" -o "$2" "$1"; }

say "asking $BASE for the release"
fetch "$BASE/manifest.json" "$TMP/manifest.json" ||
  die "couldn't read $BASE/manifest.json. Has a release been published? See https://github.com/$REPO/releases"
version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$TMP/manifest.json" | head -n 1)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "the release's manifest names no version"
# The files of that very release (never `latest`, which could move on mid-install).
if [ -n "$FEED" ]; then FILES="$BASE"; else FILES="https://github.com/$REPO/releases/download/v$version"; fi
fetch "$FILES/SHA256SUMS" "$TMP/SHA256SUMS" || die "the $version release has no SHA256SUMS"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# Downloads one file of the release into $TMP and checks it against SHA256SUMS.
download() {
  local file="$1" want got
  want="$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS")"
  [ -n "$want" ] || die "the $version release has no $file"
  say "downloading $file"
  fetch "$FILES/$file" "$TMP/$file" || die "couldn't download $FILES/$file"
  got="$(sha256_of "$TMP/$file")"
  [ "$got" = "$want" ] || die "$file doesn't match its checksum (expected $want, got $got)"
}

install_macos() {
  [ "$ARCH" = arm64 ] || die "Zeronium's releases are built for Apple silicon Macs; this one is $ARCH."
  local file="zeronium-$version-macos-arm64-app.tar.gz" new id dir dest old="" running=0
  download "$file"
  mkdir -p "$TMP/app"
  tar -xzf "$TMP/$file" -C "$TMP/app"
  new="$TMP/app/Zeronium.app"
  [ -d "$new" ] || die "the release has no Zeronium.app"
  id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$new/Contents/Info.plist" 2>/dev/null || true)"
  [ "$id" = "$BUNDLE_ID" ] || die "the downloaded app isn't Zeronium ($id)"
  codesign --verify --deep --strict "$new" 2>/dev/null || die "the downloaded app's signature doesn't check out"
  xattr -dr com.apple.quarantine "$new" 2>/dev/null || true

  if [ -w /Applications ]; then dir=/Applications; else dir="$HOME/Applications"; mkdir -p "$dir"; fi
  dest="$dir/Zeronium.app"
  pgrep -f '/Zeronium\.app/Contents/MacOS/zeronium( |$)' >/dev/null 2>&1 && running=1
  if [ -e "$dest" ]; then
    # Set aside, not deleted: a running Zeronium keeps reading its files. Zeronium
    # removes it once nothing runs from it.
    old="$dir/.Zeronium.app.old-$$"
    mv "$dest" "$old" || die "couldn't move the current $dest aside"
  fi
  if ! ditto "$new" "$dest"; then
    rm -rf "$dest"
    [ -n "$old" ] && mv "$old" "$dest"
    die "couldn't put Zeronium in $dir"
  fi
  say "installed Zeronium $version in $dest"

  [ "$MIGRATE" = 1 ] && migrate_staging
  if [ "$running" = 1 ]; then
    say "Zeronium is running: quit it (⌘Q) and open it again to start $version."
  elif [ "$OPEN" = 1 ]; then
    open "$dest" || warn "couldn't open $dest; open it from Applications"
  fi
}

# The data of Zeronium run from a checkout (scripts/dev/zrun, cargo run) lives
# in ~/.zeronium-staging; the app keeps its in ~/.zeronium. Moving it over keeps
# the chats, projects, pairings and this device's identity.
migrate_staging() {
  local src="$HOME/.zeronium-staging" dst="${ZERONIUM_DATA_DIR:-$HOME/.zeronium}" name conflicts="" backup
  [ -d "$src" ] || { warn "nothing to move: $src doesn't exist"; return 0; }
  if [ -e "$src/engine.lock" ] && lsof -t "$src/engine.lock" >/dev/null 2>&1; then
    die "an engine is still running on $src. Quit the Zeronium you run from the checkout, stop its engine (pkill -f target/release/zeronium-engine), then run this again with --migrate-staging."
  fi
  if [ -e "$dst/engine.lock" ] && lsof -t "$dst/engine.lock" >/dev/null 2>&1; then
    die "Zeronium is running on $dst. Quit it, then run this again with --migrate-staging."
  fi
  mkdir -p "$dst"
  local entries=() path
  for path in "$src"/* "$src"/.[!.]* "$src"/..?*; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    entries+=("$(basename "$path")")
  done
  for name in "${entries[@]}"; do
    [ -e "$dst/$name" ] && conflicts="$conflicts $name"
  done
  [ -z "$conflicts" ] || die "$dst already has:$conflicts. Nothing was moved; move or remove those first."
  backup="$src.backup-$(date +%Y%m%d-%H%M%S)"
  say "backing up $src to $backup"
  cp -Rc "$src" "$backup" 2>/dev/null || cp -R "$src" "$backup"
  for name in "${entries[@]}"; do
    mv "$src/$name" "$dst/$name"
  done
  link_moved_folders "$src" "$dst"
  rmdir "$src" 2>/dev/null || true
  say "moved Zeronium's data from $src to $dst (backup: $backup)"
}

# Projects and chats made in the old data folder are recorded by its full path:
# a link at each old place keeps them opening.
link_moved_folders() {
  local src="$1" dst="$2" kind path name
  for kind in projects scratch; do
    for path in "$dst/$kind"/*; do
      [ -d "$path" ] || continue
      name="$(basename "$path")"
      [ -e "$src/$kind/$name" ] || [ -L "$src/$kind/$name" ] && continue
      mkdir -p "$src/$kind"
      ln -s "$path" "$src/$kind/$name" || warn "couldn't link $src/$kind/$name to $path"
    done
  done
}

install_linux() {
  [ -e /etc/NIXOS ] && die "NixOS can't run Zeronium's release binaries. Update this machine through its Nix configuration, or build it with scripts/dev/zinstall."
  case "$ARCH" in
    x86_64 | aarch64) ;;
    arm64) ARCH=aarch64 ;;
    *) die "Zeronium's releases are built for x86_64 and aarch64 Linux; this machine is $ARCH." ;;
  esac
  local file="zeronium-$version-linux-$ARCH.tar.gz" flag="" headless=0 unit exec_start
  download "$file"
  mkdir -p "$TMP/pkg"
  tar -xzf "$TMP/$file" -C "$TMP/pkg"
  if [ -n "$MODE" ]; then
    flag="--$MODE"
  elif [ ! -e "$HOME/.zeronium/app/current" ] && [ -z "${DISPLAY:-}" ] && [ -z "${WAYLAND_DISPLAY:-}" ]; then
    say "no display here: installing headless (pass --desktop for the app)"
    flag="--headless"
  fi
  bash "$TMP/pkg/zeronium-$version-linux-$ARCH/install.sh" $flag
  [ -e "$HOME/.zeronium/app/.headless" ] && headless=1
  [ "$headless" = 1 ] && [ "$SERVICE" = 1 ] || return 0

  if ! command -v systemctl >/dev/null 2>&1 || ! systemctl --user show-environment >/dev/null 2>&1; then
    warn "no systemd --user here: start the engine with \`zeronium headless\` (updates from the app need it run as zeronium.service)"
    return 0
  fi
  unit="zeronium.service"
  if systemctl --user cat "$unit" >/dev/null 2>&1; then
    exec_start="$(systemctl --user cat "$unit" 2>/dev/null | sed -n 's/^ExecStart=//p' | tail -n 1)"
    case "$exec_start" in
      "$HOME/.local/bin/zeronium "* | "%h/.local/bin/zeronium "* | *"/.zeronium/app/current/"*)
        say "restarting $unit"
        systemctl --user restart "$unit"
        ;;
      *)
        warn "$unit runs '$exec_start', not this install. Run \`$HOME/.local/bin/zeronium daemon install\` to switch it."
        ;;
    esac
  else
    say "installing $unit"
    "$HOME/.local/bin/zeronium" daemon install
  fi
}

case "$OS" in
  Darwin) install_macos ;;
  Linux) install_linux ;;
  *) die "Zeronium installs on macOS and Linux; this is $OS." ;;
esac
