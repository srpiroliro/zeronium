use std::path::PathBuf;
use std::process::Command;

fn zeronium(dir: &std::path::Path) -> PathBuf {
    let link = dir.join("zeronium");
    #[cfg(unix)]
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_zeronium"), &link).unwrap();
    #[cfg(not(unix))]
    std::fs::copy(env!("CARGO_BIN_EXE_zeronium"), &link).unwrap();
    link
}

#[cfg(unix)]
#[test]
fn every_subcommand_s_help_is_the_shared_command_line_s() {
    let dir = tempfile::tempdir().unwrap();
    let zeronium = zeronium(dir.path());
    let version = env!("CARGO_PKG_VERSION");
    for path in zeronium_cli::subcommand_paths(version) {
        let out = Command::new(&zeronium)
            .args(&path)
            .arg("--help")
            .env("ZERONIUM_DATA_DIR", dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{path:?}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            zeronium_cli::help_for(version, &path).trim_end(),
            "zeronium {} --help",
            path.join(" ")
        );
    }
}

#[test]
fn version_is_zeronium_and_the_workspace_s() {
    let out = Command::new(env!("CARGO_BIN_EXE_zeronium"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("zeronium {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_bad_argument_exits_as_clap_does() {
    let out = Command::new(env!("CARGO_BIN_EXE_zeronium"))
        .arg("--no-such-flag")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--no-such-flag"));
}
