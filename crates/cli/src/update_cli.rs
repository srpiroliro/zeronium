use anyhow::bail;
use zeronium_update::{InstallKind, Offer};

pub async fn update(_edge_url: &str, _check_only: bool) -> anyhow::Result<()> {
    println!(
        "zeronium {}: automatic updates from zeron.sh are disabled. Update by pulling/building zeronium directly.",
        zeronium_update::app_version()
    );
    Ok(())
}

#[allow(dead_code)]
async fn _legacy_update(edge_url: &str, check_only: bool) -> anyhow::Result<()> {
    zeronium_update::channel::set_data_dir(&super::paths::data_dir());
    let manifest = zeronium_update::fetch_latest(edge_url).await?;
    let current = zeronium_update::app_version();
    let running_engine = match zeronium_update::detect_install() {
        InstallKind::MacApp { bundle } => zeronium_update::bundle_engine_version(&bundle),
        _ => None,
    };
    match zeronium_update::offer(
        &manifest,
        current,
        manifest.channel,
        running_engine.as_deref(),
        zeronium_update::channel::macos_version(),
    ) {
        Offer::Newer | Offer::Switch => {}
        Offer::Held(why) => {
            println!("zeronium {current}: {} isn't installable here. {why}", manifest.version);
            return Ok(());
        }
        Offer::Current => {
            println!(
                "zeronium {current} is up to date (latest: {}).",
                manifest.version
            );
            return Ok(());
        }
    }
    println!("zeronium {current} → {} available", manifest.version);
    if check_only {
        std::process::exit(1);
    }

    let install = zeronium_update::detect_install();
    if let Some(blocker) = install.desktop_update_blocker() {
        bail!("{blocker}");
    }
    match install {
        InstallKind::Managed { app_root } if service_running() => {
            println!(
                "downloading {}…",
                zeronium_update::headless_artifact(&manifest.version)
            );
            let data_dir = super::paths::data_dir();
            zeronium_update::prepare_install(edge_url, &manifest, &app_root, &data_dir).await?;
            let from = zeronium_update::installed_version(&InstallKind::Managed {
                app_root: app_root.clone(),
            })
            .unwrap_or_else(|| zeronium_update::current_version().to_owned());
            let requested = zeronium_update::transaction::request(
                &data_dir,
                zeronium_update::transaction::Layout::Versioned { app_root: app_root.clone() },
                &from,
                &manifest.version,
                zeronium_update::transaction::RestartMode::Service {
                    unit: zeronium_update::service_unit(),
                },
            )?;
            if let Err(err) = zeronium_update::restart_service() {
                zeronium_update::transaction::fail_request(
                    &data_dir,
                    &requested.id,
                    "Zeronium couldn't restart to install the update, so nothing changed.".into(),
                );
                bail!("couldn't restart the engine service: {err:#}");
            }
            println!("engine service restarting; waiting for {} to prove it's ready…", manifest.version);
            wait_for_outcome(&data_dir, &requested).await
        }
        InstallKind::Managed { app_root } => {
            println!(
                "downloading {}…",
                zeronium_update::headless_artifact(&manifest.version)
            );
            zeronium_update::stage_headless(edge_url, &manifest, &app_root).await?;
            zeronium_update::apply_headless(&app_root, &manifest.version)?;
            println!(
                "installed {} (current → {})",
                app_root.join(zeronium_update::managed_dir(&manifest.version)).display(),
                manifest.version
            );
            match zeronium_update::restart_service() {
                Ok(()) => println!("engine service restarted."),
                Err(err) => println!(
                    "note: service restart failed ({err:#}) — restart the engine manually to finish."
                ),
            }
            Ok(())
        }
        InstallKind::MacApp { bundle } => {
            println!(
                "downloading {}…",
                zeronium_update::mac_app_artifact(&manifest.version)
            );
            let data_dir = super::paths::data_dir();
            let staged = zeronium_update::stage_mac_app(edge_url, &manifest, &data_dir).await?;
            zeronium_update::apply_mac_app(&staged, &bundle)?;
            println!("updated {} — relaunch Zeronium to finish.", bundle.display());
            Ok(())
        }
        #[cfg(windows)]
        InstallKind::WindowsPortable { directory } => {
            let staged = zeronium_update::windows::stage(edge_url, &manifest, &directory).await?;
            zeronium_update::windows::apply(&staged, &directory, false)?;
            println!(
                "updated to {} — relaunch Zeronium to finish.",
                manifest.version
            );
            Ok(())
        }
        InstallKind::Unmanaged => {
            bail!(
                "this binary is not update-managed (source build or hand-copied).\n\
                 Linux: curl -fsSL https://zeronium.sh/install.sh | sh, or run install.sh from the release tarball\n\
                 macOS: download the new Zeronium.app dmg, or rebuild from source.\n\
                 Windows: install with the Zeronium setup .exe from {}, or rebuild from source.",
                zeronium_update::LATEST_RELEASE_PAGE
            )
        }
    }
}

fn service_running() -> bool {
    let unit = zeronium_update::service_unit();
    cfg!(target_os = "linux")
        && zeronium_update::systemctl_query(&unit)
            .args(["--quiet", "is-active", &unit])
            .status()
            .is_ok_and(|status| status.success())
}

async fn wait_for_outcome(
    data_dir: &std::path::Path,
    requested: &zeronium_update::transaction::Transaction,
) -> anyhow::Result<()> {
    use zeronium_update::UpdateState;
    let limit = std::time::Duration::from_secs(requested.deadline_secs + 120);
    let started = std::time::Instant::now();
    while started.elapsed() < limit {
        let report = zeronium_update::transaction::report(data_dir).filter(|r| r.id == requested.id);
        match report.as_ref().map(|report| report.state) {
            Some(UpdateState::Updated) => {
                println!("updated to {}.", requested.target);
                return Ok(());
            }
            Some(UpdateState::RolledBack | UpdateState::Failed) => {
                let reason = report.and_then(|report| report.reason).unwrap_or_default();
                bail!("the update didn't go through. {reason}");
            }
            _ => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
        }
    }
    bail!(
        "the update hasn't finished after {} min. Check `zeronium daemon status`.",
        limit.as_secs() / 60
    )
}
