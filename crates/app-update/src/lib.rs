//! Zeronium's own updates, from the fork's GitHub Releases (`DIV-026`).
//!
//! A release (`.github/workflows/release.yml`, on a `v*` tag) publishes
//! `manifest.json` (`{ version, files: { name: { sha256 } } }`) beside its
//! artifacts. This crate reads the newest release's manifest, works out how
//! this copy of Zeronium was installed, downloads and checks the artifact for
//! it, and installs it:
//!
//! - `Zeronium.app` (macOS): the bundle is copied beside the running one and
//!   swapped in; the app relaunches into it.
//! - `~/.zeronium/app/current` (Linux, from a release tarball): the tarball's
//!   own `install.sh` publishes it; a `systemd --user` service restarts.
//!
//! Builds from a checkout never check. `zinstall` and Nix installs are told
//! about a release but update the way they were installed. This is a lean,
//! fork-owned port of the parts of upstream's removed `crates/update` that a
//! GitHub-hosted feed needs; no Zeron feed, channel, trial or telemetry.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail, ensure};
use futures::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

pub const REPOSITORY: &str = "srpiroliro/zeronium";
pub const RELEASES_PAGE: &str = "https://github.com/srpiroliro/zeronium/releases";
/// A base URL serving `manifest.json` and the artifacts, in place of GitHub (tests, mirrors).
pub const RELEASES_ENV: &str = "ZERONIUM_RELEASES_URL";
/// `off` turns every check off.
pub const UPDATES_ENV: &str = "ZERONIUM_UPDATES";
/// Installs (or reinstalls) the newest release on macOS or Linux.
pub const INSTALL_COMMAND: &str =
    "curl -fsSL https://github.com/srpiroliro/zeronium/releases/latest/download/install.sh | bash";
/// The release bundle's identifier; a bundle with any other one (a dev build) never updates.
pub const MAC_BUNDLE_ID: &str = "sh.zeronium.app";

const METADATA_MAX_BYTES: usize = 1 << 20;
const METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub fn enabled() -> bool {
    enabled_by(std::env::var(UPDATES_ENV).ok().as_deref())
}

fn enabled_by(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("off" | "0" | "false" | "no" | "never")
    )
}

/// Where releases come from: GitHub, or a base URL that serves the same files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    base: Option<String>,
}

impl Feed {
    pub fn github() -> Self {
        Self { base: None }
    }

    pub fn at(base: &str) -> anyhow::Result<Self> {
        Ok(Self { base: Some(validate_base(base)?) })
    }

    pub fn from_env() -> anyhow::Result<Self> {
        match std::env::var(RELEASES_ENV).ok().filter(|v| !v.trim().is_empty()) {
            Some(base) => Self::at(&base),
            None => Ok(Self::github()),
        }
    }

    pub fn manifest_url(&self) -> String {
        match &self.base {
            Some(base) => format!("{base}/manifest.json"),
            None => format!("https://github.com/{REPOSITORY}/releases/latest/download/manifest.json"),
        }
    }

    /// A file of one release (by its tag, never `latest`, so a release published
    /// mid-update can't swap the file under the manifest that vouched for it).
    pub fn file_url(&self, version: &str, file: &str) -> String {
        match &self.base {
            Some(base) => format!("{base}/{file}"),
            None => format!("https://github.com/{REPOSITORY}/releases/download/v{version}/{file}"),
        }
    }
}

fn validate_base(value: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(value.trim()).context("the release feed isn't a URL")?;
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    ensure!(
        local || (url.scheme() == "https" && url.host_str().is_some()),
        "the release feed must use HTTPS"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none(),
        "the release feed must be a plain base URL"
    );
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub files: BTreeMap<String, FileMeta>,
    #[serde(default, rename = "minimumMacOS", skip_serializing_if = "Option::is_none")]
    pub minimum_macos: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FileMeta {
    #[serde(default)]
    pub sha256: Option<String>,
}

impl Manifest {
    pub fn sha256_of(&self, file: &str) -> Option<&str> {
        self.files.get(file)?.sha256.as_deref().map(str::trim).filter(|s| is_hex_sha256(s))
    }
}

pub fn parse_version(version: &str) -> Option<semver::Version> {
    semver::Version::parse(version.trim().trim_start_matches('v')).ok()
}

/// `latest` is a later release than `current` (both must be versions).
pub fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// How this copy of Zeronium was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// A release `Zeronium.app`.
    App { bundle: PathBuf },
    /// `~/.zeronium/app/<version>` from a release tarball, published as `current`.
    Managed { app_root: PathBuf },
    /// `target/{debug,release}` of a checkout.
    Checkout,
    /// `scripts/dev/zinstall` into `~/.local/lib/zeronium`.
    Zinstall,
    /// NixOS or the Nix store: release binaries don't run there.
    Nix,
    Other,
}

impl Install {
    /// Asks GitHub about releases at all.
    pub fn checks(&self) -> bool {
        !matches!(self, Self::Checkout)
    }

    /// Can download and install a release by itself.
    pub fn updates_itself(&self) -> bool {
        matches!(self, Self::App { .. } | Self::Managed { .. })
    }

    /// What to run (or do) by hand when it doesn't update itself.
    pub fn manual(&self) -> Option<String> {
        match self {
            Self::App { .. } | Self::Managed { .. } | Self::Checkout => None,
            Self::Zinstall => Some("zinstall --pull".into()),
            Self::Nix => Some("Update Zeronium through this machine's Nix configuration".into()),
            Self::Other => Some(INSTALL_COMMAND.into()),
        }
    }

    /// The release file for this install, and what's in it.
    pub fn plan(&self, version: &str) -> Option<(String, Payload)> {
        plan_for(self, version, std::env::consts::OS, std::env::consts::ARCH)
    }
}

fn plan_for(install: &Install, version: &str, os: &str, arch: &str) -> Option<(String, Payload)> {
    match install {
        Install::App { bundle } if os == "macos" => {
            let arch = if arch == "aarch64" { "arm64" } else { arch };
            Some((
                format!("zeronium-{version}-macos-{arch}-app.tar.gz"),
                Payload::MacApp { current: Some(bundle.clone()) },
            ))
        }
        Install::Managed { .. } if os == "linux" => {
            Some((format!("zeronium-{version}-linux-{arch}.tar.gz"), Payload::Package))
        }
        _ => None,
    }
}

pub fn detect() -> Install {
    let Ok(exe) = std::env::current_exe() else {
        return Install::Other;
    };
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    detect_from(&exe, home.as_deref(), Path::new("/etc/NIXOS").exists())
}

pub fn detect_from(exe: &Path, home: Option<&Path>, nixos: bool) -> Install {
    if in_checkout(exe) {
        return Install::Checkout;
    }
    if let Some(bundle) = release_bundle(exe) {
        return Install::App { bundle };
    }
    if let Some(home) = home {
        let app_root = home.join(".zeronium").join("app");
        if exe.starts_with(&app_root) {
            return Install::Managed { app_root };
        }
        if exe.starts_with(home.join(".local").join("lib").join("zeronium")) {
            return Install::Zinstall;
        }
    }
    if nixos || exe.starts_with("/nix/store") {
        return Install::Nix;
    }
    Install::Other
}

fn in_checkout(exe: &Path) -> bool {
    let parts: Vec<&str> = exe.components().filter_map(|c| c.as_os_str().to_str()).collect();
    let profile = |name: &str| matches!(name, "debug" | "release" | "dev-debug");
    parts.windows(2).any(|w| w[0] == "target" && profile(w[1]))
        || parts.windows(3).any(|w| w[0] == "target" && w[1].contains('-') && profile(w[2]))
}

fn release_bundle(exe: &Path) -> Option<PathBuf> {
    let bundle = exe
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app") && exe.starts_with(dir.join("Contents").join("MacOS")))?;
    let plist = std::fs::read_to_string(bundle.join("Contents").join("Info.plist")).ok()?;
    (plist_string(&plist, "CFBundleIdentifier").as_deref() == Some(MAC_BUNDLE_ID)).then(|| bundle.to_path_buf())
}

/// A `<string>` value of an XML plist (packaging writes `xml1`).
pub fn plist_string(plist: &str, key: &str) -> Option<String> {
    let after = plist.split(&format!("<key>{key}</key>")).nth(1)?;
    let value = after.trim_start().strip_prefix("<string>")?;
    let end = value.find("</string>")?;
    Some(value[..end].trim().to_owned()).filter(|v| !v.is_empty())
}

pub fn bundle_version(bundle: &Path) -> Option<String> {
    let plist = std::fs::read_to_string(bundle.join("Contents").join("Info.plist")).ok()?;
    plist_string(&plist, "ZeroniumVersion").or_else(|| plist_string(&plist, "CFBundleShortVersionString"))
}

fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn client() -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("zeronium/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            if attempt.previous().iter().any(|url| url.scheme() == "https") && attempt.url().scheme() != "https" {
                return attempt.error("a redirect would leave HTTPS");
            }
            attempt.follow()
        }))
        .build()
        .context("building the HTTP client")
}

/// The newest release's `manifest.json`.
pub async fn fetch_manifest(feed: &Feed) -> anyhow::Result<Manifest> {
    let url = feed.manifest_url();
    let body = tokio::time::timeout(METADATA_TIMEOUT, async {
        let response = client()?
            .get(&url)
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .with_context(|| format!("asking {url}"))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            bail!("no release has been published yet");
        }
        ensure!(status.is_success(), "{url} answered {status}");
        ensure!(
            response.content_length().is_none_or(|n| n <= METADATA_MAX_BYTES as u64),
            "the release manifest is too large"
        );
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("reading the release manifest")?;
            ensure!(body.len() + chunk.len() <= METADATA_MAX_BYTES, "the release manifest is too large");
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await
    .map_err(|_| anyhow!("{url} took too long to answer"))??;
    let manifest: Manifest = serde_json::from_slice(&body).context("reading the release manifest")?;
    ensure!(parse_version(&manifest.version).is_some(), "the release manifest names no version");
    Ok(manifest)
}

/// Downloads `url` to `dest`, refusing it unless its SHA-256 is `sha256`.
/// `progress` hears (bytes so far, total when known).
pub async fn download(
    url: &str,
    dest: &Path,
    sha256: &str,
    mut progress: impl FnMut(u64, Option<u64>),
) -> anyhow::Result<()> {
    ensure!(is_hex_sha256(sha256), "no checksum to check {url} against");
    let partial = dest.with_extension("partial");
    let response = client()?
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?
        .error_for_status()
        .with_context(|| format!("downloading {url}"))?;
    let total = response.content_length();
    let mut out = tokio::fs::File::create(&partial)
        .await
        .with_context(|| format!("creating {}", partial.display()))?;
    let mut hasher = Sha256::new();
    let mut have = 0u64;
    let mut stream = response.bytes_stream();
    let written = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("downloading the release")?;
            hasher.update(&chunk);
            out.write_all(&chunk).await.context("writing the download")?;
            have += chunk.len() as u64;
            progress(have, total);
        }
        out.flush().await.context("writing the download")?;
        anyhow::Ok(())
    }
    .await;
    drop(out);
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(error);
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(sha256) {
        let _ = tokio::fs::remove_file(&partial).await;
        bail!("the download didn't match its checksum (expected {sha256}, got {actual})");
    }
    tokio::fs::rename(&partial, dest)
        .await
        .with_context(|| format!("moving {} into place", dest.display()))
}

/// What a release file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    /// `Zeronium.app` (from `-macos-<arch>-app.tar.gz`). `current` is the running bundle,
    /// whose signing team the new one must share.
    MacApp { current: Option<PathBuf> },
    /// `zeronium-<version>-linux-<arch>/` with its `install.sh` and engine.
    Package,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub version: String,
    /// The checked `Zeronium.app`, or the unpacked package folder.
    pub path: PathBuf,
}

pub struct Stage<'a> {
    pub feed: &'a Feed,
    pub manifest: &'a Manifest,
    /// Holds one folder per version (`<data dir>/updates`).
    pub updates_dir: &'a Path,
    pub file: &'a str,
    pub payload: &'a Payload,
    /// Check the bundle's code signature (off only in tests).
    pub check_signature: bool,
}

/// Downloads, unpacks and checks a release, once: staged again, it's reused.
pub async fn stage(stage: Stage<'_>, progress: impl FnMut(u64, Option<u64>)) -> anyhow::Result<Staged> {
    let version = stage.manifest.version.trim().to_owned();
    ensure!(parse_version(&version).is_some(), "the release names no version");
    let sha256 = stage
        .manifest
        .sha256_of(stage.file)
        .ok_or_else(|| anyhow!("the {version} release has no {} for this device", stage.file))?
        .to_owned();
    let dir = stage.updates_dir.join(&version);
    if let Some(staged) = already_staged(&dir, &version, stage.payload).await {
        return Ok(staged);
    }
    prune_stages(stage.updates_dir, Some(&version));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let result = async {
        let tarball = dir.join(stage.file);
        download(&stage.feed.file_url(&version, stage.file), &tarball, &sha256, progress).await?;
        let unpack = dir.join(".unpack");
        std::fs::create_dir_all(&unpack)?;
        let unpacked = untar(&tarball, &unpack).await;
        let _ = std::fs::remove_file(&tarball);
        unpacked?;
        let staged = match stage.payload {
            Payload::MacApp { current } => {
                finish_mac(&unpack, &dir, &version, current.as_deref(), stage.check_signature).await?
            }
            Payload::Package => finish_package(&unpack, &dir, &version).await?,
        };
        let _ = std::fs::remove_dir_all(&unpack);
        Ok(Staged { version: version.clone(), path: staged })
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

async fn already_staged(dir: &Path, version: &str, payload: &Payload) -> Option<Staged> {
    let path = match payload {
        Payload::MacApp { .. } => {
            let app = dir.join("Zeronium.app");
            (bundle_version(&app).as_deref() == Some(version)).then_some(app)?
        }
        Payload::Package => {
            let package = dir.join("package");
            reports(&package.join("zeronium-engine"), &format!("zeronium-engine {version}")).await.ok()?;
            package
        }
    };
    Some(Staged { version: version.to_owned(), path })
}

/// Removes staged versions other than `keep`.
pub fn prune_stages(updates_dir: &Path, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if keep.is_none_or(|keep| entry.file_name() != keep) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

async fn untar(tarball: &Path, into: &Path) -> anyhow::Result<()> {
    let output = tokio::process::Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(into)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("running tar")?;
    ensure!(
        output.status.success(),
        "unpacking the release failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// `binary --version` prints exactly `said`.
async fn reports(binary: &Path, said: &str) -> anyhow::Result<()> {
    let output = tokio::time::timeout(
        VERSION_TIMEOUT,
        tokio::process::Command::new(binary)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| anyhow!("{} didn't say its version in time", binary.display()))?
    .with_context(|| format!("running {}", binary.display()))?;
    let reported = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    ensure!(
        output.status.success() && reported == said,
        "{} says {reported:?}, not {said:?}",
        binary.display()
    );
    Ok(())
}

async fn finish_mac(
    unpack: &Path,
    dir: &Path,
    version: &str,
    current: Option<&Path>,
    check_signature: bool,
) -> anyhow::Result<PathBuf> {
    let app = unpack.join("Zeronium.app");
    ensure!(app.is_dir(), "the release has no Zeronium.app");
    let plist = std::fs::read_to_string(app.join("Contents").join("Info.plist")).context("reading the new app's Info.plist")?;
    ensure!(
        plist_string(&plist, "CFBundleIdentifier").as_deref() == Some(MAC_BUNDLE_ID),
        "the new app isn't Zeronium ({MAC_BUNDLE_ID})"
    );
    ensure!(
        bundle_version(&app).as_deref() == Some(version),
        "the new app isn't version {version}"
    );
    if check_signature {
        check_mac_signature(&app, current)?;
    }
    reports(&app.join("Contents").join("MacOS").join("zeronium"), &format!("zeronium {version}")).await?;
    let staged = dir.join("Zeronium.app");
    std::fs::rename(&app, &staged).with_context(|| format!("moving {} into place", staged.display()))?;
    Ok(staged)
}

fn check_mac_signature(app: &Path, current: Option<&Path>) -> anyhow::Result<()> {
    let output = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .output()
        .context("running codesign")?;
    ensure!(
        output.status.success(),
        "the new app's signature doesn't check out: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    if let Some(team) = current.and_then(team_of) {
        ensure!(
            team_of(app).as_deref() == Some(team.as_str()),
            "the new app isn't signed by this app's developer ({team})"
        );
    }
    Ok(())
}

/// A bundle's signing team, `None` for an ad-hoc signature.
pub fn team_of(bundle: &Path) -> Option<String> {
    let output = std::process::Command::new("/usr/bin/codesign")
        .args(["-dv", "--verbose=2"])
        .arg(bundle)
        .output()
        .ok()?;
    team_in(&String::from_utf8_lossy(&output.stderr))
}

fn team_in(codesign: &str) -> Option<String> {
    codesign
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))
        .map(str::trim)
        .filter(|team| !team.is_empty() && *team != "not set")
        .map(str::to_owned)
}

async fn finish_package(unpack: &Path, dir: &Path, version: &str) -> anyhow::Result<PathBuf> {
    let mut tops = std::fs::read_dir(unpack)?.flatten().map(|e| e.path()).filter(|p| p.is_dir());
    let (Some(top), None) = (tops.next(), tops.next()) else {
        bail!("the release tarball isn't one folder");
    };
    ensure!(top.join("install.sh").is_file(), "the release has no install.sh");
    reports(&top.join("zeronium-engine"), &format!("zeronium-engine {version}")).await?;
    let staged = dir.join("package");
    std::fs::rename(&top, &staged).with_context(|| format!("moving {} into place", staged.display()))?;
    Ok(staged)
}

/// Swaps a staged `Zeronium.app` in for `bundle`. The running app keeps its files
/// (they're open); the old bundle waits beside it as `.Zeronium.app.old-<pid>`
/// until [`prune_retired_bundles`].
pub fn apply_mac(staged: &Path, bundle: &Path) -> anyhow::Result<()> {
    let parent = bundle.parent().context("the app has no folder")?;
    let name = bundle.file_name().context("the app has no name")?.to_string_lossy().into_owned();
    let pid = std::process::id();
    let fresh = parent.join(format!(".{name}.new-{pid}"));
    let old = parent.join(format!(".{name}.old-{pid}"));
    let _ = std::fs::remove_dir_all(&fresh);
    let copied = std::process::Command::new("/usr/bin/ditto")
        .arg(staged)
        .arg(&fresh)
        .output()
        .context("running ditto")?;
    if !copied.status.success() {
        let _ = std::fs::remove_dir_all(&fresh);
        bail!(
            "copying the new app beside {} failed: {}",
            bundle.display(),
            String::from_utf8_lossy(&copied.stderr).trim()
        );
    }
    if let Err(error) = std::fs::rename(bundle, &old) {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(blocked(error, bundle)).context("moving the current app aside");
    }
    if let Err(error) = std::fs::rename(&fresh, bundle) {
        let _ = std::fs::rename(&old, bundle);
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(blocked(error, bundle)).context("putting the new app in place");
    }
    Ok(())
}

fn blocked(error: std::io::Error, bundle: &Path) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        anyhow!(
            "macOS didn't let Zeronium replace {} ({error}). Allow Zeronium under System Settings → Privacy & Security → App Management, or reinstall with: {INSTALL_COMMAND}",
            bundle.display()
        )
    } else {
        anyhow!(error)
    }
}

/// Removes `.Zeronium.app.old-*` / `.new-*` left beside `bundle` once nothing runs from them.
pub fn prune_retired_bundles(bundle: &Path) {
    let (Some(parent), Some(name)) = (bundle.parent(), bundle.file_name()) else {
        return;
    };
    let name = name.to_string_lossy();
    let (old, new) = (format!(".{name}.old-"), format!(".{name}.new-"));
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if (file.starts_with(&old) || file.starts_with(&new)) && !process_runs_from(&entry.path()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Some process's executable lives under `dir` (or it can't tell).
pub fn process_runs_from(dir: &Path) -> bool {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let mut pids = vec![0 as libc::pid_t; 8192];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: the buffer is `bytes` long and lives across the call.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return true;
        }
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        pids.iter().take(count as usize).filter(|pid| **pid > 0).any(|&pid| {
            // SAFETY: `path` is PROC_PIDPATHINFO_MAXSIZE bytes and lives across the call.
            let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
            len > 0 && Path::new(std::ffi::OsStr::from_bytes(&path[..len as usize])).starts_with(&dir)
        })
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return true;
        };
        entries.flatten().any(|entry| {
            std::fs::read_link(entry.path().join("exe")).is_ok_and(|exe| {
                let exe = exe.to_string_lossy();
                Path::new(exe.strip_suffix(" (deleted)").unwrap_or(&exe)).starts_with(&dir)
            })
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = dir;
        false
    }
}

/// Publishes a staged Linux package with its own `install.sh` (which keeps a
/// headless install headless), then removes the staged copy.
pub async fn apply_package(package: &Path) -> anyhow::Result<()> {
    let output = tokio::time::timeout(
        INSTALL_TIMEOUT,
        tokio::process::Command::new("bash")
            .arg(package.join("install.sh"))
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| anyhow!("install.sh took too long"))?
    .context("running install.sh")?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = said.lines().rev().take(6).collect();
        bail!(
            "install.sh failed ({}): {}",
            output.status,
            tail.into_iter().rev().collect::<Vec<_>>().join(" ")
        );
    }
    let _ = std::fs::remove_dir_all(package);
    Ok(())
}

/// The `systemd --user` unit this engine runs in (`zeronium.service`, or `ZERONIUM_SERVICE_UNIT`).
pub fn systemd_unit() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let unit = std::env::var("ZERONIUM_SERVICE_UNIT")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| "zeronium.service".into());
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        in_service_cgroup(&cgroups, &unit).then_some(unit)
    }
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn in_service_cgroup(cgroups: &str, unit: &str) -> bool {
    cgroups
        .lines()
        .filter_map(|line| line.rsplit(':').next())
        .any(|path| path.split('/').any(|part| part == unit))
}

/// Asks systemd to restart `unit` without waiting (the restart stops this process).
pub fn restart_unit(unit: &str) -> anyhow::Result<()> {
    let output = std::process::Command::new("systemctl")
        .args(["--user", "--no-block", "restart", unit])
        .output()
        .context("running systemctl")?;
    ensure!(
        output.status.success(),
        "systemctl couldn't restart {unit}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
