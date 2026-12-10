//! Local packaged-resource integrity verification (`package-manifest.json`,
//! `ui/`, `plugins-builtin/`, macOS bundle `Info.plist`, and Windows
//! `beta/<version>/` layouts). Purely local filesystem checks — zero network.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// Current engine version string, honoring `ZERONIUM_ENGINE_VERSION` at
/// compile time when set by release packaging.
pub const fn current_version() -> &'static str {
    match option_env!("ZERONIUM_ENGINE_VERSION") {
        Some(version) => version,
        None => env!("CARGO_PKG_VERSION"),
    }
}

/// Name of the per-release package inventory written by desktop packaging
/// scripts into the package resource root.
pub const PACKAGE_MANIFEST_FILE: &str = "package-manifest.json";

/// Required entry scripts of a packaged `ui/` folder: main/onboarding,
/// first-run intro, and consent windows.
pub const REQUIRED_UI_FILES: &[&str] = &[
    "app.luau",
    "intro.luau",
    "consent.luau",
    "template_consent.luau",
];

/// Required built-in plugins shipped with a packaged desktop release.
pub const REQUIRED_BUILTIN_PLUGINS: &[&str] = &["git", "github", "parallax-scenes"];

/// Per-release inventory written into a packaged desktop resource root so
/// startup checks and engine built-in discovery verify the exact shipped
/// component files, their SHA-256 digests, and the expected engine version.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PackageManifest {
    pub engine_version: String,
    #[serde(default)]
    pub engine_sha256: Option<String>,
    #[serde(default)]
    pub ui: Vec<String>,
    #[serde(default)]
    pub ui_sha256: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub builtins: BTreeMap<String, Vec<String>>,
    pub builtins_sha256: BTreeMap<String, BTreeMap<String, String>>,
}

/// Whether `package-manifest.json` is strictly required for a package check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestPolicy {
    Required,
    AllowLegacy,
}

/// Typed outcome of packaged resource verification distinguishing confirmed
/// integrity failures from transient OS I/O errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageVerifyError {
    Integrity(String),
    Transient(String),
}

impl std::fmt::Display for PackageVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Integrity(msg) | Self::Transient(msg) => f.write_str(msg),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    core: Vec<u64>,
    pre: Vec<PreId>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PreId {
    Num(u64),
    Text(String),
}

fn parse_version(v: &str) -> Option<Version> {
    let v = v.trim().trim_start_matches('v');
    let (core, pre) = match v.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (v, None),
    };
    let core: Vec<u64> = core
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    if core.is_empty() {
        return None;
    }
    let pre = match pre {
        None => Vec::new(),
        Some(pre) => pre
            .split('.')
            .map(|id| {
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    None
                } else if id.chars().all(|c| c.is_ascii_digit()) {
                    id.parse().ok().map(PreId::Num)
                } else {
                    Some(PreId::Text(id.to_ascii_lowercase()))
                }
            })
            .collect::<Option<_>>()?,
    };
    Some(Version { core, pre })
}

/// Whether an I/O error represents an indeterminate/transient condition rather
/// than a confirmed missing/corrupt/symlinked file.
pub fn is_transient_io_error(err: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    if matches!(
        err.kind(),
        ErrorKind::PermissionDenied
            | ErrorKind::WouldBlock
            | ErrorKind::Interrupted
            | ErrorKind::TimedOut
    ) {
        return true;
    }
    #[cfg(unix)]
    if let Some(code) = err.raw_os_error() {
        return matches!(
            code,
            libc::EACCES
                | libc::EAGAIN
                | libc::EBUSY
                | libc::EINTR
                | libc::EIO
                | libc::EMFILE
                | libc::ENFILE
                | libc::ENOMEM
        );
    }
    #[cfg(windows)]
    if let Some(code) = err.raw_os_error() {
        return matches!(code, 4 | 5 | 8 | 32 | 33);
    }
    false
}

fn classify_io_err(path: &Path, err: std::io::Error) -> PackageVerifyError {
    let msg = format!("{}: {err}", path.display());
    if is_transient_io_error(&err) {
        PackageVerifyError::Transient(msg)
    } else {
        PackageVerifyError::Integrity(msg)
    }
}

fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn check_real_dir_typed(path: &Path) -> Result<(), PackageVerifyError> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| classify_io_err(path, e))?;
    if meta.is_dir() && !is_reparse_point(&meta) {
        Ok(())
    } else {
        Err(PackageVerifyError::Integrity(format!(
            "{} is not a real directory",
            path.display()
        )))
    }
}

fn check_real_file_typed(path: &Path) -> Result<(), PackageVerifyError> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| classify_io_err(path, e))?;
    if meta.is_file() && !is_reparse_point(&meta) {
        Ok(())
    } else {
        Err(PackageVerifyError::Integrity(format!(
            "{} is not a real file",
            path.display()
        )))
    }
}

/// Strip Windows' extended-length verbatim prefix strictly from short
/// drive-letter paths (`\\?\C:\...`).
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    const MAX_SHORT_DRIVE_PATH: usize = 240;
    let Some(text) = path.to_str() else {
        return path;
    };
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes.len() < MAX_SHORT_DRIVE_PATH
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Whether `path` is a real directory (never a symlink or Windows junction).
pub fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !is_reparse_point(&m))
}

/// Whether `path` is a real file (never a symlink or Windows reparse point).
pub fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !is_reparse_point(&m))
}

fn safe_relative_package_path(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains('\\')
        || rel.contains('\0')
        || Path::new(rel).is_absolute()
    {
        return false;
    }
    rel.split('/')
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
}

fn safe_package_component(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains(':')
        && !name.contains('\0')
}

fn safe_relative_builtin_path(rel: &str) -> bool {
    safe_relative_package_path(rel) && rel.split('/').all(|part| !part.starts_with('.'))
}

fn real_file_within_typed(
    base: &Path,
    rel: &str,
    verified_dirs: &mut HashSet<PathBuf>,
) -> Result<(), PackageVerifyError> {
    if !safe_relative_package_path(rel) {
        return Err(PackageVerifyError::Integrity(format!(
            "unsafe package relative path: {rel:?}"
        )));
    }
    let mut cur = base.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        cur.push(part);
        if parts.peek().is_some() {
            if !verified_dirs.contains(&cur) {
                check_real_dir_typed(&cur)?;
                verified_dirs.insert(cur.clone());
            }
        } else {
            return check_real_file_typed(&cur);
        }
    }
    Err(PackageVerifyError::Integrity(format!(
        "empty package relative path: {rel:?}"
    )))
}

fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_real_file_hex_checked(path: &Path) -> Result<String, PackageVerifyError> {
    use sha2::Digest as _;
    use std::io::Read as _;
    check_real_file_typed(path)?;
    let mut file = std::fs::File::open(path).map_err(|e| classify_io_err(path, e))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| classify_io_err(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Read and validate [`PACKAGE_MANIFEST_FILE`] from `resource_root` if present.
pub fn read_package_manifest_checked(
    resource_root: &Path,
) -> Result<Option<PackageManifest>, PackageVerifyError> {
    let path = resource_root.join(PACKAGE_MANIFEST_FILE);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(classify_io_err(&path, e)),
        Ok(meta) if !meta.is_file() || is_reparse_point(&meta) => {
            return Err(PackageVerifyError::Integrity(format!(
                "{} is not a real file",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    let bytes = std::fs::read(&path).map_err(|e| classify_io_err(&path, e))?;
    let manifest: PackageManifest = serde_json::from_slice(&bytes)
        .map_err(|e| PackageVerifyError::Integrity(format!("invalid package manifest: {e}")))?;
    parse_version(manifest.engine_version.trim()).ok_or_else(|| {
        PackageVerifyError::Integrity("package manifest has invalid engine_version".into())
    })?;
    if let Some(ref engine_sha) = manifest.engine_sha256
        && !is_hex_sha256(engine_sha)
    {
        return Err(PackageVerifyError::Integrity(
            "package manifest has invalid engine_sha256".into(),
        ));
    }
    if manifest.ui.is_empty() || !manifest.ui.iter().all(|rel| safe_relative_package_path(rel)) {
        return Err(PackageVerifyError::Integrity(
            "package manifest has invalid ui list".into(),
        ));
    }
    if let Some(ref ui_digests) = manifest.ui_sha256 {
        let mut unique_ui = HashSet::with_capacity(manifest.ui.len());
        if !manifest.ui.iter().all(|rel| unique_ui.insert(rel.as_str()))
            || ui_digests.len() != unique_ui.len()
            || !manifest
                .ui
                .iter()
                .all(|rel| ui_digests.get(rel).is_some_and(|hex| is_hex_sha256(hex)))
        {
            return Err(PackageVerifyError::Integrity(
                "package manifest has invalid or incomplete ui_sha256".into(),
            ));
        }
    }
    if manifest.builtins.is_empty()
        || !manifest.builtins.iter().all(|(id, files)| {
            safe_package_component(id)
                && !files.is_empty()
                && files.iter().all(|rel| safe_relative_builtin_path(rel))
        })
    {
        return Err(PackageVerifyError::Integrity(
            "package manifest has invalid builtins list".into(),
        ));
    }
    if manifest.builtins_sha256.len() != manifest.builtins.len() {
        return Err(PackageVerifyError::Integrity(
            "package manifest builtins_sha256 plugins do not match builtins".into(),
        ));
    }
    for (id, files) in &manifest.builtins {
        let Some(digests) = manifest.builtins_sha256.get(id) else {
            return Err(PackageVerifyError::Integrity(format!(
                "package manifest missing builtins_sha256 for {id}"
            )));
        };
        if digests.len() != files.len()
            || !files
                .iter()
                .all(|rel| digests.get(rel).is_some_and(|hex| is_hex_sha256(hex)))
        {
            return Err(PackageVerifyError::Integrity(format!(
                "package manifest has invalid or incomplete builtins_sha256 for {id}"
            )));
        }
    }
    Ok(Some(manifest))
}

pub fn read_package_manifest_builtin_ids_best_effort(resource_root: &Path) -> Vec<String> {
    const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
    let path = resource_root.join(PACKAGE_MANIFEST_FILE);
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return Vec::new();
    };
    if !meta.is_file() || is_reparse_point(&meta) || meta.len() > MAX_MANIFEST_BYTES {
        return Vec::new();
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let mut ids = BTreeSet::new();
    for field in ["builtins", "builtins_sha256"] {
        if let Some(map) = value.get(field).and_then(|v| v.as_object()) {
            for key in map.keys() {
                if safe_package_component(key) {
                    ids.insert(key.clone());
                }
            }
        }
    }
    ids.into_iter().collect()
}

fn bundled_ui_complete_typed(ui: &Path) -> Result<(), PackageVerifyError> {
    check_real_dir_typed(ui)?;
    for file in REQUIRED_UI_FILES {
        let path = ui.join(file);
        let meta = std::fs::symlink_metadata(&path).map_err(|e| classify_io_err(&path, e))?;
        if !meta.is_file() || is_reparse_point(&meta) || meta.len() == 0 {
            return Err(PackageVerifyError::Integrity(format!(
                "{} is empty or not a real file",
                path.display()
            )));
        }
    }
    Ok(())
}

fn collect_real_files(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut BTreeSet<String>,
) -> Result<(), PackageVerifyError> {
    const MAX_PACKAGE_FILES: usize = 20_000;
    const MAX_PACKAGE_DEPTH: usize = 32;
    if depth > MAX_PACKAGE_DEPTH {
        return Err(PackageVerifyError::Integrity(
            "package directory depth exceeds limit".into(),
        ));
    }
    let entries = std::fs::read_dir(dir).map_err(|e| classify_io_err(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| classify_io_err(dir, e))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(PackageVerifyError::Integrity(
                "package contains non-UTF-8 file name".into(),
            ));
        };
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(PackageVerifyError::Integrity(
                "package contains invalid file name".into(),
            ));
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| classify_io_err(&path, e))?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(PackageVerifyError::Integrity(format!(
                "package contains symlink or reparse point: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            collect_real_files(&path, &rel, depth + 1, out)?;
        } else if meta.is_file() {
            if !out.insert(rel) || out.len() > MAX_PACKAGE_FILES {
                return Err(PackageVerifyError::Integrity(
                    "package exceeds file inventory limit".into(),
                ));
            }
        } else {
            return Err(PackageVerifyError::Integrity(format!(
                "package contains non-regular file: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn exact_file_inventory(
    root: &Path,
    expected: &[String],
    expected_digests: Option<&BTreeMap<String, String>>,
) -> Result<(), PackageVerifyError> {
    check_real_dir_typed(root)?;
    if expected.is_empty() {
        return Err(PackageVerifyError::Integrity(
            "expected package inventory is empty".into(),
        ));
    }
    let mut want = BTreeSet::new();
    for rel in expected {
        if !safe_relative_package_path(rel) || !want.insert(rel.as_str()) {
            return Err(PackageVerifyError::Integrity(format!(
                "invalid or duplicate manifest entry: {rel:?}"
            )));
        }
    }
    let mut actual = BTreeSet::new();
    collect_real_files(root, "", 0, &mut actual)?;
    if actual.len() != want.len() || !actual.iter().all(|rel| want.contains(rel.as_str())) {
        return Err(PackageVerifyError::Integrity(format!(
            "directory inventory mismatch under {}",
            root.display()
        )));
    }
    if let Some(digests) = expected_digests {
        for rel in &actual {
            let Some(expected_hex) = digests.get(rel) else {
                return Err(PackageVerifyError::Integrity(format!(
                    "missing expected digest for {rel}"
                )));
            };
            let mut file_path = root.to_path_buf();
            for part in rel.split('/') {
                file_path.push(part);
            }
            let actual_hex = sha256_real_file_hex_checked(&file_path)?;
            if actual_hex != *expected_hex {
                return Err(PackageVerifyError::Integrity(format!(
                    "SHA-256 digest mismatch for {}",
                    file_path.display()
                )));
            }
        }
    }
    Ok(())
}

fn bundled_plugins_complete_exact(
    dir: &Path,
    expected: &BTreeMap<String, Vec<String>>,
    expected_digests: Option<&BTreeMap<String, BTreeMap<String, String>>>,
    exact_files: bool,
) -> Result<(), PackageVerifyError> {
    check_real_dir_typed(dir)?;
    if expected.is_empty() {
        return Err(PackageVerifyError::Integrity(
            "expected built-in plugin list is empty".into(),
        ));
    }
    let entries = std::fs::read_dir(dir).map_err(|e| classify_io_err(dir, e))?;
    let mut present = HashSet::new();
    let mut verified_dirs = HashSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| classify_io_err(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            if exact_files {
                return Err(PackageVerifyError::Integrity(format!(
                    "unexpected hidden entry in plugins-builtin: {name}"
                )));
            }
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| classify_io_err(&path, e))?;
        if is_reparse_point(&meta) || meta.file_type().is_symlink() {
            return Err(PackageVerifyError::Integrity(format!(
                "symlink or reparse point in plugins-builtin: {}",
                path.display()
            )));
        }
        if !meta.is_dir() {
            if exact_files {
                return Err(PackageVerifyError::Integrity(format!(
                    "unexpected non-directory in plugins-builtin: {}",
                    path.display()
                )));
            }
            continue;
        }
        let Some(expected_files) = expected.get(&name) else {
            return Err(PackageVerifyError::Integrity(format!(
                "unlisted built-in plugin folder: {name}"
            )));
        };
        let manifest_path = path.join("zeronium-plugin.json");
        check_real_file_typed(&manifest_path)?;
        let manifest_bytes =
            std::fs::read(&manifest_path).map_err(|e| classify_io_err(&manifest_path, e))?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).map_err(|e| {
            PackageVerifyError::Integrity(format!(
                "invalid built-in manifest {}: {e}",
                manifest_path.display()
            ))
        })?;
        let entry_name = manifest
            .get("entry")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("init.luau");
        real_file_within_typed(&path, entry_name, &mut verified_dirs)?;
        let plugin_digests = expected_digests.and_then(|m| m.get(&name));
        if exact_files {
            exact_file_inventory(&path, expected_files, plugin_digests)?;
        }
        present.insert(name);
    }
    if present.len() == expected.len() && expected.keys().all(|id| present.contains(id)) {
        Ok(())
    } else {
        Err(PackageVerifyError::Integrity(
            "built-in plugin folder set does not match expected inventory".into(),
        ))
    }
}

pub fn verify_packaged_resources(
    resource_root: &Path,
    policy: ManifestPolicy,
) -> Result<Option<PackageManifest>, PackageVerifyError> {
    check_real_dir_typed(resource_root)?;
    let manifest = read_package_manifest_checked(resource_root)?;
    let ui = resource_root.join("ui");
    bundled_ui_complete_typed(&ui)?;
    let plugins = resource_root.join("plugins-builtin");
    match (manifest, policy) {
        (Some(m), _) => {
            exact_file_inventory(&ui, &m.ui, m.ui_sha256.as_ref())?;
            bundled_plugins_complete_exact(&plugins, &m.builtins, Some(&m.builtins_sha256), true)?;
            Ok(Some(m))
        }
        (None, ManifestPolicy::Required) => Err(PackageVerifyError::Integrity(format!(
            "missing required {PACKAGE_MANIFEST_FILE} in {}",
            resource_root.display()
        ))),
        (None, ManifestPolicy::AllowLegacy) => {
            let expected: BTreeMap<String, Vec<String>> = REQUIRED_BUILTIN_PLUGINS
                .iter()
                .map(|id| ((*id).to_owned(), Vec::new()))
                .collect();
            bundled_plugins_complete_exact(&plugins, &expected, None, false)?;
            Ok(None)
        }
    }
}

pub fn packaged_resources_complete(resource_root: &Path) -> bool {
    verify_packaged_resources(resource_root, ManifestPolicy::Required).is_ok()
}

pub fn verify_windows_version_files(
    files: &Path,
    policy: ManifestPolicy,
) -> Result<Option<PackageManifest>, PackageVerifyError> {
    if let Some(beta_dir) = files.parent()
        && !beta_dir.as_os_str().is_empty()
    {
        check_real_dir_typed(beta_dir)?;
        if let Some(root_dir) = beta_dir.parent()
            && !root_dir.as_os_str().is_empty()
            && root_dir.parent().is_some()
        {
            check_real_dir_typed(root_dir)?;
        }
    }
    let engine_dir = files.join("engine");
    let engine_exe = engine_dir.join("zeronium.exe");
    check_real_dir_typed(files)?;
    check_real_dir_typed(&engine_dir)?;
    check_real_file_typed(&engine_exe)?;
    let engine_meta =
        std::fs::symlink_metadata(&engine_exe).map_err(|e| classify_io_err(&engine_exe, e))?;
    if !engine_meta.is_file() || is_reparse_point(&engine_meta) || engine_meta.len() == 0 {
        return Err(PackageVerifyError::Integrity(format!(
            "{} is empty or not a real file",
            engine_exe.display()
        )));
    }
    let manifest = verify_packaged_resources(files, policy)?;
    if let Some(expected_sha) = manifest
        .as_ref()
        .and_then(|m| m.engine_sha256.as_deref())
    {
        let actual_sha = sha256_real_file_hex_checked(&engine_exe)?;
        if actual_sha != expected_sha {
            return Err(PackageVerifyError::Integrity(format!(
                "{} checksum mismatch",
                engine_exe.display()
            )));
        }
    }
    Ok(manifest)
}

pub fn windows_version_files_complete(files: &Path) -> bool {
    verify_windows_version_files(files, ManifestPolicy::Required).is_ok()
}

/// Resolve the Windows installation root for an executable (parent of the
/// canonical executable when available, otherwise parent of `exe`).
pub fn resolve_windows_install_root(exe: &Path, canonical_exe: Option<&Path>) -> Option<PathBuf> {
    let effective = canonical_exe.unwrap_or(exe);
    effective.parent().map(Path::to_path_buf)
}

pub fn bundle_engine_version_checked(bundle: &Path) -> Result<Option<String>, PackageVerifyError> {
    let plist_path = bundle.join("Contents/Info.plist");
    check_real_file_typed(&plist_path)?;
    let bytes = std::fs::read(&plist_path).map_err(|e| classify_io_err(&plist_path, e))?;
    let plist = String::from_utf8(bytes).map_err(|e| {
        PackageVerifyError::Integrity(format!("invalid UTF-8 in {}: {e}", plist_path.display()))
    })?;
    Ok(plist_string(&plist, "ZeroniumEngineVersion")
        .or_else(|| plist_string(&plist, "CFBundleShortVersionString")))
}

fn plist_string(plist: &str, key: &str) -> Option<String> {
    let after_key = plist.split(&format!("<key>{key}</key>")).nth(1)?;
    let value = after_key.trim_start().strip_prefix("<string>")?;
    let end = value.find("</string>")?;
    Some(value[..end].trim().to_owned()).filter(|v| !v.is_empty())
}
