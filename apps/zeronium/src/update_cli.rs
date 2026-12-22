//! `zeronium update [--check] [--all]`: Zeronium's own releases (`DIV-032`), through the running engine.

use std::time::Duration;

use serde_json::{Value, json};
use zeronium_proto::{AppInstall, AppUpdateApplied, AppUpdatePhase as Phase, AppUpdateStatus};
use zeronium_rpc::methods;

const ONLINE_SECS: i64 = 70;
const DEVICES_WAIT: Duration = Duration::from_secs(10);

struct Target {
    id: Option<String>,
    name: String,
}

pub async fn run(check_only: bool, all: bool, ipc_port: u16, data_dir: &std::path::Path) -> anyhow::Result<()> {
    let client = zeronium_rpc::connect_ipc(ipc_port, Some(data_dir)).await.map_err(|e| {
        anyhow::anyhow!("no Zeronium running on 127.0.0.1:{ipc_port} ({e}). Start it (or `zeronium headless`) first.")
    })?;
    let mut targets = vec![Target { id: None, name: "This device".into() }];
    if all {
        let here = client.call(methods::LOCAL_DEVICE, json!({})).await.ok();
        let here = here.as_ref().and_then(|v| v["deviceId"].as_str()).unwrap_or_default().to_owned();
        let mut devices = client.subscribe(methods::WATCH_DEVICES, json!({})).await?;
        let list = tokio::time::timeout(DEVICES_WAIT, devices.recv()).await.ok().flatten().unwrap_or(Value::Null);
        let now = chrono::Utc::now();
        for device in list.as_array().into_iter().flatten() {
            let (Some(id), name) = (device["id"].as_str(), device["name"].as_str().unwrap_or("a device")) else {
                continue;
            };
            if id == here || device["platform"].as_str() == Some("ios") {
                continue;
            }
            let online = device["lastSeenAt"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .is_some_and(|at| (now - at.with_timezone(&chrono::Utc)).num_seconds() <= ONLINE_SECS);
            let capable = device["capabilities"].as_array().is_some_and(|c| {
                c.iter().any(|c| c.as_str() == Some(zeronium_proto::capabilities::APP_UPDATES_V1))
            });
            if !online {
                println!("{name}: offline, skipped");
            } else if !capable {
                let version = device["version"].as_str().unwrap_or("an older Zeronium");
                println!("{name}: runs {version}, which can't update itself yet. Install a release there once:");
                println!("  {}", zeronium_app_update_command());
            } else {
                targets.push(Target { id: Some(id.to_owned()), name: name.to_owned() });
            }
        }
    }
    let mut failed = false;
    for target in &targets {
        let params = match &target.id {
            Some(id) => json!({ "targetDeviceId": id }),
            None => json!({}),
        };
        let status: AppUpdateStatus = match client.call_as(methods::CHECK_APP_UPDATE, params.clone()).await {
            Ok(status) => status,
            Err(error) => {
                println!("{}: couldn't check ({error})", target.name);
                failed = true;
                continue;
            }
        };
        println!("{}: {}", target.name, describe(&status));
        let installable = status.can_apply
            && status.install == AppInstall::Managed
            && matches!(status.phase, Phase::Ready | Phase::Available | Phase::Failed);
        if check_only || !installable {
            continue;
        }
        match client.call_as::<AppUpdateApplied>(methods::APPLY_APP_UPDATE, params).await {
            Ok(applied) => println!(
                "  installed {}; {}",
                applied.version,
                match applied.restart.as_str() {
                    "service" => "its service restarts into it now",
                    "app" => "restart the app to start it",
                    _ => "restart Zeronium there to start it",
                }
            ),
            Err(error) => {
                println!("  couldn't install it: {error}");
                failed = true;
            }
        }
    }
    if failed {
        anyhow::bail!("some updates didn't happen");
    }
    Ok(())
}

fn zeronium_app_update_command() -> &'static str {
    "curl -fsSL https://github.com/srpiroliro/zeronium/releases/latest/download/install.sh | bash"
}

fn describe(status: &AppUpdateStatus) -> String {
    let latest = status.latest.as_deref().unwrap_or("?");
    let how = match status.install {
        AppInstall::App => "the app",
        AppInstall::Managed => "a release install",
        AppInstall::Checkout => "a build from a checkout",
        AppInstall::Zinstall => "zinstall",
        AppInstall::Nix => "Nix",
        AppInstall::Other => "an unmanaged binary",
    };
    let base = format!("Zeronium {} ({how})", status.version);
    match status.phase {
        Phase::Off => format!("{base}; doesn't check for releases"),
        Phase::UpToDate => format!("{base}, the newest release"),
        Phase::Ready if status.install == AppInstall::App => {
            format!("{base}; {latest} is ready. Restart Zeronium from its sidebar (Restart to update)")
        }
        Phase::Ready | Phase::Available | Phase::Downloading => match (&status.manual, status.can_apply) {
            (Some(manual), false) => format!("{base}; {latest} is out. {manual}"),
            _ => format!("{base}; {latest} is out"),
        },
        Phase::Restarting => format!("{base}; restarting into {latest}"),
        Phase::Failed => format!("{base}; {}", status.message.as_deref().unwrap_or("the last update failed")),
        _ => format!("{base}; no release found yet"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(phase: &str, install: &str, can_apply: bool) -> AppUpdateStatus {
        serde_json::from_value(json!({
            "version": "0.3.29", "latest": "0.3.30", "phase": phase, "install": install, "canApply": can_apply,
        }))
        .unwrap()
    }

    #[test]
    fn it_says_what_each_install_does_next() {
        assert!(describe(&status("upToDate", "managed", false)).ends_with("the newest release"));
        assert!(describe(&status("ready", "app", true)).contains("Restart Zeronium from its sidebar"));
        let mut zinstall = status("available", "zinstall", false);
        zinstall.manual = Some("zinstall --pull".into());
        assert!(describe(&zinstall).ends_with("0.3.30 is out. zinstall --pull"));
        assert!(describe(&status("off", "checkout", false)).contains("doesn't check"));
    }
}
