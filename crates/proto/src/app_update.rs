//! Zeronium's own updates, from the fork's GitHub Releases (`DIV-032`).
//!
//! Each engine reports how it was installed, the newest release it found and
//! where an update stands. The desktop shows one row per device from these, and
//! applies one with `ApplyAppUpdate` (forwarded with `targetDeviceId`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppUpdatePhase {
    /// No checks: a build from a checkout, or `ZERONIUM_UPDATES=off`.
    #[default]
    Off,
    Idle,
    Checking,
    UpToDate,
    /// A newer release exists, not downloaded (it can't be here, or isn't yet).
    Available,
    Downloading,
    /// Downloaded and checked: applying it is a swap and a restart.
    Ready,
    Installing,
    /// Installed; waiting for the app or the service to start the new version.
    Restarting,
    Failed,
    /// Recognized but unknown to this build: a newer engine's phase.
    #[serde(other)]
    Unknown,
}

/// How this Zeronium was installed, which decides how (and if) it updates itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppInstall {
    /// `Zeronium.app` from a release: swaps the bundle, then the app relaunches.
    App,
    /// `~/.zeronium/app/current` from a release tarball (Linux, desktop or headless).
    Managed,
    /// Built from a checkout (`target/…`): never checks.
    Checkout,
    /// `scripts/dev/zinstall` (`~/.local/lib/zeronium`): updated from source.
    Zinstall,
    /// NixOS, where release binaries don't run: updated through Nix.
    Nix,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateStatus {
    /// The version running now.
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    #[serde(default)]
    pub phase: AppUpdatePhase,
    #[serde(default)]
    pub install: AppInstall,
    /// `ApplyAppUpdate` can install it here (for `App`, only the app on this device may ask).
    #[serde(default)]
    pub can_apply: bool,
    /// How an applied update starts: `app` (the app relaunches), `service` (systemd
    /// restarts the engine), or `manual`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<String>,
    /// What to run by hand when it can't update itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual: Option<String>,
    /// A failure, or why it can't update itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Download progress, 0 to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    /// Unix seconds of the last finished check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
}

impl AppUpdateStatus {
    /// Worth a row: something newer, on its way, or a failure.
    pub fn show_update_notice(&self) -> bool {
        matches!(
            self.phase,
            AppUpdatePhase::Available
                | AppUpdatePhase::Downloading
                | AppUpdatePhase::Ready
                | AppUpdatePhase::Installing
                | AppUpdatePhase::Restarting
                | AppUpdatePhase::Failed
        ) && (self.phase == AppUpdatePhase::Failed || self.latest.is_some())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateApplied {
    pub version: String,
    /// `app`, `service` or `manual`, as in [`AppUpdateStatus::restart`].
    pub restart: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_is_camel_case_and_tolerates_newer_words() {
        let status = AppUpdateStatus {
            version: "0.3.29".into(),
            latest: Some("0.3.30".into()),
            phase: AppUpdatePhase::UpToDate,
            install: AppInstall::Managed,
            can_apply: true,
            checked_at: Some(1),
            ..AppUpdateStatus::default()
        };
        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["phase"], "upToDate");
        assert_eq!(wire["install"], "managed");
        assert_eq!(wire["canApply"], true);
        assert_eq!(wire["checkedAt"], 1);
        let later: AppUpdateStatus = serde_json::from_value(serde_json::json!({
            "version": "0.4.0", "phase": "someNewPhase", "install": "someNewKind"
        }))
        .unwrap();
        assert_eq!(later.phase, AppUpdatePhase::Unknown);
        assert_eq!(later.install, AppInstall::Other);
    }

    #[test]
    fn only_news_and_failures_make_a_row() {
        let mut status = AppUpdateStatus { version: "0.3.29".into(), ..Default::default() };
        for phase in [AppUpdatePhase::Off, AppUpdatePhase::Checking, AppUpdatePhase::UpToDate] {
            status.phase = phase;
            assert!(!status.show_update_notice(), "{phase:?}");
        }
        status.phase = AppUpdatePhase::Available;
        assert!(!status.show_update_notice(), "available, but nothing named");
        status.latest = Some("0.3.30".into());
        assert!(status.show_update_notice());
        status.latest = None;
        status.phase = AppUpdatePhase::Failed;
        assert!(status.show_update_notice());
    }
}
