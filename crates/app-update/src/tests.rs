use super::*;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Serves `files` (path → bytes) over plain HTTP on 127.0.0.1; anything else is a 404.
async fn serve(files: HashMap<String, Vec<u8>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let files = Arc::new(files);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let files = files.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n) = socket.read(&mut buf).await else { return };
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                let line = String::from_utf8_lossy(&request);
                let path = line.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_owned();
                let (status, body) = match files.get(&path) {
                    Some(body) => ("200 OK", body.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    format!("http://{address}")
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn tar_of(root: &Path, entry: &str) -> Vec<u8> {
    let out = root.join("out.tar.gz");
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(root)
        .arg(entry)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(out).unwrap()
}

#[cfg(unix)]
fn package(version: &str, engine_says: &str) -> (tempfile::TempDir, Vec<u8>) {
    let root = tempfile::tempdir().unwrap();
    let top = format!("zeronium-{version}-linux-x86_64");
    script(&root.path().join(&top).join("zeronium-engine"), &format!("echo '{engine_says}'"));
    script(
        &root.path().join(&top).join("install.sh"),
        "mkdir -p \"$HOME/installed\" && cp -R \"$(dirname \"$0\")\" \"$HOME/installed/\"",
    );
    let bytes = tar_of(root.path(), &top);
    (root, bytes)
}

#[cfg(unix)]
fn mac_app(version: &str, id: &str) -> (tempfile::TempDir, Vec<u8>) {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("Zeronium.app");
    std::fs::create_dir_all(app.join("Contents")).unwrap();
    std::fs::write(app.join("Contents/Info.plist"), plist(id, version)).unwrap();
    script(&app.join("Contents/MacOS/zeronium"), &format!("echo 'zeronium {version}'"));
    let bytes = tar_of(root.path(), "Zeronium.app");
    (root, bytes)
}

fn plist(id: &str, version: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n\t<key>ZeroniumVersion</key>\n\t<string>{version}</string>\n</dict></plist>\n"
    )
}

fn manifest(version: &str, files: &[(&str, &[u8])]) -> Manifest {
    Manifest {
        version: version.into(),
        files: files
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), FileMeta { sha256: Some(sha(bytes)) }))
            .collect(),
        minimum_macos: None,
    }
}

#[test]
fn off_means_off() {
    assert!(enabled_by(None));
    assert!(enabled_by(Some("")));
    assert!(enabled_by(Some("on")));
    for off in ["off", "OFF", " 0 ", "false", "no", "never"] {
        assert!(!enabled_by(Some(off)), "{off}");
    }
}

#[test]
fn github_serves_the_manifest_from_latest_and_files_from_their_tag() {
    let feed = Feed::github();
    assert_eq!(
        feed.manifest_url(),
        "https://github.com/srpiroliro/zeronium/releases/latest/download/manifest.json"
    );
    assert_eq!(
        feed.file_url("0.3.30", "zeronium-0.3.30-linux-x86_64.tar.gz"),
        "https://github.com/srpiroliro/zeronium/releases/download/v0.3.30/zeronium-0.3.30-linux-x86_64.tar.gz"
    );
    let mirror = Feed::at("https://example.com/zeronium/").unwrap();
    assert_eq!(mirror.manifest_url(), "https://example.com/zeronium/manifest.json");
    assert_eq!(mirror.file_url("1.0.0", "a.tar.gz"), "https://example.com/zeronium/a.tar.gz");
    assert!(Feed::at("http://example.com").is_err(), "plain HTTP off this machine");
    assert!(Feed::at("http://127.0.0.1:9/feed").is_ok());
    assert!(Feed::at("https://user:pw@example.com").is_err());
    assert!(Feed::at("https://example.com/?q=1").is_err());
    assert!(Feed::at("not a url").is_err());
}

#[test]
fn versions_compare_as_semver() {
    assert!(newer("0.3.30", "0.3.29"));
    assert!(newer("v0.4.0", "0.3.99"));
    assert!(newer("0.3.10", "0.3.9"), "numerically, not as text");
    assert!(newer("0.3.30", "0.3.30-beta.2"), "a release is after its betas");
    assert!(!newer("0.3.29", "0.3.29"));
    assert!(!newer("0.3.28", "0.3.29"));
    assert!(!newer("garbage", "0.3.29"));
    assert!(!newer("0.3.30", "garbage"));
}

#[test]
fn a_checksum_must_be_a_sha256() {
    let mut m = manifest("1.0.0", &[("a", b"x")]);
    assert!(m.sha256_of("a").is_some());
    assert!(m.sha256_of("b").is_none());
    m.files.insert("short".into(), FileMeta { sha256: Some("abc".into()) });
    assert!(m.sha256_of("short").is_none());
    m.files.insert("none".into(), FileMeta { sha256: None });
    assert!(m.sha256_of("none").is_none());
}

#[test]
fn installs_are_told_apart_by_where_they_run_from() {
    let home = Path::new("/home/me");
    let detect = |exe: &str, nixos: bool| detect_from(Path::new(exe), Some(home), nixos);
    assert_eq!(
        detect("/home/me/.zeronium/app/.releases/0.3.30.gen-ab/0.3.30/zeronium-engine", false),
        Install::Managed { app_root: home.join(".zeronium/app") }
    );
    assert_eq!(detect("/home/me/Projects/zeronium/target/release/zeronium-engine", false), Install::Checkout);
    assert_eq!(detect("/home/me/Projects/zeronium/target/debug/deps/engine-1234", false), Install::Checkout);
    assert_eq!(
        detect("/w/target/aarch64-apple-darwin/release/zeronium-engine", false),
        Install::Checkout
    );
    assert_eq!(detect("/home/me/.local/lib/zeronium/zeronium", true), Install::Zinstall, "zinstall on NixOS");
    assert_eq!(detect("/nix/store/abc-zeronium/bin/zeronium", false), Install::Nix);
    assert_eq!(detect("/home/me/.local/bin/zeronium", true), Install::Nix);
    assert_eq!(detect("/home/me/.local/bin/zeronium", false), Install::Other);
    assert_eq!(detect("/usr/local/bin/zeronium", false), Install::Other);
}

#[test]
fn only_a_release_bundle_is_an_app_install() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Zeronium.app");
    std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    let exe = bundle.join("Contents/MacOS/Zeronium Engine");
    std::fs::write(bundle.join("Contents/Info.plist"), plist(MAC_BUNDLE_ID, "0.3.30")).unwrap();
    assert_eq!(detect_from(&exe, None, false), Install::App { bundle: bundle.clone() });
    assert_eq!(bundle_version(&bundle).as_deref(), Some("0.3.30"));
    std::fs::write(bundle.join("Contents/Info.plist"), plist("sh.zeronium.staging", "0.3.30")).unwrap();
    assert_eq!(detect_from(&exe, None, false), Install::Other, "a dev bundle never updates itself");
    assert_eq!(detect_from(&bundle.join("Contents/Resources/x"), None, false), Install::Other);
}

#[test]
fn each_install_names_its_release_file() {
    let app = Install::App { bundle: "/Applications/Zeronium.app".into() };
    let managed = Install::Managed { app_root: "/home/me/.zeronium/app".into() };
    assert_eq!(
        plan_for(&app, "0.3.30", "macos", "aarch64").map(|p| p.0),
        Some("zeronium-0.3.30-macos-arm64-app.tar.gz".into())
    );
    assert_eq!(
        plan_for(&managed, "0.3.30", "linux", "x86_64"),
        Some(("zeronium-0.3.30-linux-x86_64.tar.gz".into(), Payload::Package))
    );
    assert_eq!(
        plan_for(&managed, "0.3.30", "linux", "aarch64").map(|p| p.0),
        Some("zeronium-0.3.30-linux-aarch64.tar.gz".into())
    );
    assert_eq!(plan_for(&app, "0.3.30", "linux", "x86_64"), None);
    for other in [Install::Checkout, Install::Zinstall, Install::Nix, Install::Other] {
        assert_eq!(plan_for(&other, "0.3.30", "linux", "x86_64"), None, "{other:?}");
        assert!(!other.updates_itself());
    }
    assert!(!Install::Checkout.checks());
    assert!(Install::Nix.checks());
    assert_eq!(Install::Zinstall.manual().as_deref(), Some("zinstall --pull"));
    assert_eq!(Install::Other.manual().as_deref(), Some(INSTALL_COMMAND));
    assert_eq!(app.manual(), None);
}

#[test]
fn the_service_is_found_in_the_cgroup() {
    let cgroups = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/zeronium.service\n";
    assert!(in_service_cgroup(cgroups, "zeronium.service"));
    assert!(!in_service_cgroup(cgroups, "zeronium-cloud.service"));
    assert!(!in_service_cgroup("0::/user.slice/session-2.scope\n", "zeronium.service"));
}

#[test]
fn an_ad_hoc_signature_has_no_team() {
    assert_eq!(team_in("Identifier=sh.zeronium.app\nTeamIdentifier=ABCDE12345\n").as_deref(), Some("ABCDE12345"));
    assert_eq!(team_in("Signature=adhoc\nTeamIdentifier=not set\n"), None);
    assert_eq!(team_in("nothing"), None);
}

#[tokio::test]
async fn no_release_yet_says_so() {
    let base = serve(HashMap::new()).await;
    let error = fetch_manifest(&Feed::at(&base).unwrap()).await.unwrap_err().to_string();
    assert!(error.contains("no release has been published yet"), "{error}");
}

#[tokio::test]
async fn a_manifest_needs_a_version() {
    let base = serve(HashMap::from([("manifest.json".into(), br#"{"version":"nope"}"#.to_vec())])).await;
    assert!(fetch_manifest(&Feed::at(&base).unwrap()).await.is_err());
    let base = serve(HashMap::from([(
        "manifest.json".into(),
        br#"{"version":"0.3.30","minimumMacOS":"13.0","files":{"a":{"sha256":"00"}}}"#.to_vec(),
    )]))
    .await;
    let m = fetch_manifest(&Feed::at(&base).unwrap()).await.unwrap();
    assert_eq!(m.version, "0.3.30");
    assert_eq!(m.minimum_macos.as_deref(), Some("13.0"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_package_is_staged_once_checked_and_installed_by_its_own_script() {
    let file = "zeronium-0.9.0-linux-x86_64.tar.gz";
    let (_src, bytes) = package("0.9.0", "zeronium-engine 0.9.0");
    let m = manifest("0.9.0", &[(file, &bytes)]);
    let base = serve(HashMap::from([(file.to_owned(), bytes.clone())])).await;
    let feed = Feed::at(&base).unwrap();
    let updates = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(updates.path().join("0.8.0")).unwrap();
    let mut heard = Vec::new();
    let staged = stage(
        Stage { feed: &feed, manifest: &m, updates_dir: updates.path(), file, payload: &Payload::Package, check_signature: false },
        |have, total| heard.push((have, total)),
    )
    .await
    .unwrap();
    assert_eq!(staged.path, updates.path().join("0.9.0/package"));
    assert!(staged.path.join("install.sh").is_file());
    assert!(!updates.path().join("0.8.0").exists(), "older stages go");
    assert!(!updates.path().join("0.9.0").join(file).exists(), "the tarball goes once unpacked");
    assert_eq!(heard.last(), Some(&(bytes.len() as u64, Some(bytes.len() as u64))));

    let offline = Feed::at("http://127.0.0.1:9").unwrap();
    let again = stage(
        Stage { feed: &offline, manifest: &m, updates_dir: updates.path(), file, payload: &Payload::Package, check_signature: false },
        |_, _| {},
    )
    .await
    .unwrap();
    assert_eq!(again, staged, "a staged version is reused, not downloaded again");

    let home = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("HOME");
    // SAFETY: tests in this module don't read HOME concurrently.
    unsafe { std::env::set_var("HOME", home.path()) };
    let applied = apply_package(&staged.path).await;
    match previous {
        Some(home) => unsafe { std::env::set_var("HOME", home) },
        None => unsafe { std::env::remove_var("HOME") },
    }
    applied.unwrap();
    assert!(home.path().join("installed/package/zeronium-engine").is_file());
    assert!(!staged.path.exists(), "the staged copy goes once installed");
}

#[cfg(unix)]
#[tokio::test]
async fn a_package_that_isn_t_what_it_says_is_refused_and_cleared() {
    let file = "zeronium-0.9.0-linux-x86_64.tar.gz";
    let updates = tempfile::tempdir().unwrap();
    let (_src, bytes) = package("0.9.0", "zeronium-engine 0.8.0");
    let base = serve(HashMap::from([(file.to_owned(), bytes.clone())])).await;
    let feed = Feed::at(&base).unwrap();
    let m = manifest("0.9.0", &[(file, &bytes)]);
    let error = stage(
        Stage { feed: &feed, manifest: &m, updates_dir: updates.path(), file, payload: &Payload::Package, check_signature: false },
        |_, _| {},
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("not \"zeronium-engine 0.9.0\""), "{error}");
    assert!(!updates.path().join("0.9.0").exists());

    let wrong = manifest("0.9.0", &[(file, b"something else")]);
    let error = stage(
        Stage { feed: &feed, manifest: &wrong, updates_dir: updates.path(), file, payload: &Payload::Package, check_signature: false },
        |_, _| {},
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("checksum"), "{error}");
    assert!(!updates.path().join("0.9.0").exists());

    let missing = manifest("0.9.0", &[]);
    let error = stage(
        Stage { feed: &feed, manifest: &missing, updates_dir: updates.path(), file, payload: &Payload::Package, check_signature: false },
        |_, _| {},
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("has no"), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_mac_app_must_be_zeronium_at_the_release_s_version() {
    let file = "zeronium-0.9.0-macos-arm64-app.tar.gz";
    let updates = tempfile::tempdir().unwrap();
    let payload = Payload::MacApp { current: None };
    for (id, version, said) in [
        ("sh.zeronium.staging", "0.9.0", "isn't Zeronium"),
        (MAC_BUNDLE_ID, "0.8.0", "isn't version 0.9.0"),
    ] {
        let (_src, bytes) = mac_app(version, id);
        let base = serve(HashMap::from([(file.to_owned(), bytes.clone())])).await;
        let feed = Feed::at(&base).unwrap();
        let m = manifest("0.9.0", &[(file, &bytes)]);
        let error = stage(
            Stage { feed: &feed, manifest: &m, updates_dir: updates.path(), file, payload: &payload, check_signature: false },
            |_, _| {},
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains(said), "{error}");
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_mac_app_is_swapped_in_and_the_old_one_set_aside() {
    let file = "zeronium-0.9.0-macos-arm64-app.tar.gz";
    let (_src, bytes) = mac_app("0.9.0", MAC_BUNDLE_ID);
    let base = serve(HashMap::from([(file.to_owned(), bytes.clone())])).await;
    let feed = Feed::at(&base).unwrap();
    let m = manifest("0.9.0", &[(file, &bytes)]);
    let updates = tempfile::tempdir().unwrap();
    let payload = Payload::MacApp { current: None };
    let staged = stage(
        Stage { feed: &feed, manifest: &m, updates_dir: updates.path(), file, payload: &payload, check_signature: false },
        |_, _| {},
    )
    .await
    .unwrap();
    assert_eq!(bundle_version(&staged.path).as_deref(), Some("0.9.0"));

    let applications = tempfile::tempdir().unwrap();
    let bundle = applications.path().join("Zeronium.app");
    std::fs::create_dir_all(bundle.join("Contents")).unwrap();
    std::fs::write(bundle.join("Contents/Info.plist"), plist(MAC_BUNDLE_ID, "0.8.0")).unwrap();
    apply_mac(&staged.path, &bundle).unwrap();
    assert_eq!(bundle_version(&bundle).as_deref(), Some("0.9.0"));
    let retired = applications.path().join(format!(".Zeronium.app.old-{}", std::process::id()));
    assert_eq!(bundle_version(&retired).as_deref(), Some("0.8.0"));
    prune_retired_bundles(&bundle);
    assert!(!retired.exists(), "nothing runs from it, so it goes");
    assert!(bundle.exists());
}
