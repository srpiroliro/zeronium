//! Zeronium's own updates from the fork's GitHub Releases (`DIV-026`).
//!
//! Every engine checks the newest release an hour apart (20 s after it starts),
//! reports what it found as [`AppUpdateStatus`] (`WatchAppUpdate`), and, when it
//! can install releases itself (a release `Zeronium.app`, or a release tarball
//! under `~/.zeronium/app`), downloads and checks the newer one ahead of time.
//! `ApplyAppUpdate` then only swaps it in:
//!
//! - the app: the bundle is swapped, and the app on this device stops the engine
//!   and relaunches (only that app may ask);
//! - a Linux install: its `install.sh` publishes it and, under `systemd --user`,
//!   the service restarts into it (any paired device may ask).
//!
//! Checkout builds never check; `ZERONIUM_UPDATES=off` turns checks off.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use zeronium_app_update::{self as releases, Install, Payload, Staged};
use zeronium_proto::{AppInstall, AppUpdateApplied, AppUpdatePhase as Phase, AppUpdateStatus};

const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(60 * 60);
const RETRY: [Duration; 4] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
    Duration::from_secs(30 * 60),
];
/// Lets `ApplyAppUpdate`'s reply reach the caller before systemd stops this engine.
const RESTART_AFTER: Duration = Duration::from_millis(1500);
/// `ApplyAppUpdate` may download first; a forwarded call waits this long.
pub const APPLY_REPLY_DEADLINE: Duration = Duration::from_secs(8 * 60);

#[derive(Clone)]
pub struct AppUpdates {
    inner: Arc<Inner>,
}

struct Inner {
    install: Install,
    version: String,
    feed: Option<releases::Feed>,
    updates_dir: PathBuf,
    managed_by_app: bool,
    blocker: Option<String>,
    tx: watch::Sender<AppUpdateStatus>,
    work: tokio::sync::Mutex<()>,
    staged: Mutex<Option<Staged>>,
    wake: Notify,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn kind_of(install: &Install) -> AppInstall {
    match install {
        Install::App { .. } => AppInstall::App,
        Install::Managed { .. } => AppInstall::Managed,
        Install::Checkout => AppInstall::Checkout,
        Install::Zinstall => AppInstall::Zinstall,
        Install::Nix => AppInstall::Nix,
        Install::Other => AppInstall::Other,
    }
}

/// A bundle macOS runs from a read-only place (a disk image, App Translocation) can't replace itself.
fn mac_blocker(bundle: &Path) -> Option<String> {
    let path = bundle.to_string_lossy();
    (path.contains("/AppTranslocation/") || path.starts_with("/Volumes/")).then(|| {
        "Zeronium is running from a read-only place. Move it to your Applications folder and open it from there to get updates.".into()
    })
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl AppUpdates {
    pub fn new(data_dir: &Path) -> Self {
        let install = releases::detect();
        let on = releases::enabled();
        let feed = if on && install.checks() {
            match releases::Feed::from_env() {
                Ok(feed) => Some(feed),
                Err(error) => {
                    tracing::warn!(%error, "app updates: ignoring {}", releases::RELEASES_ENV);
                    None
                }
            }
        } else {
            None
        };
        Self::with(install, feed, data_dir, std::env::var_os(zeronium_launch::MANAGED_ENV).is_some(), on)
    }

    fn with(install: Install, feed: Option<releases::Feed>, data_dir: &Path, managed_by_app: bool, on: bool) -> Self {
        let version = zeronium_launch::current_version().to_owned();
        let blocker = match &install {
            Install::App { bundle } => mac_blocker(bundle),
            _ => None,
        };
        let status = AppUpdateStatus {
            version: version.clone(),
            phase: if feed.is_some() { Phase::Idle } else { Phase::Off },
            install: kind_of(&install),
            manual: install.manual(),
            message: (!on).then(|| format!("Updates are off ({}=off).", releases::UPDATES_ENV)),
            ..AppUpdateStatus::default()
        };
        Self {
            inner: Arc::new(Inner {
                install,
                version,
                feed,
                updates_dir: data_dir.join("updates"),
                managed_by_app,
                blocker,
                tx: watch::channel(status).0,
                work: tokio::sync::Mutex::new(()),
                staged: Mutex::new(None),
                wake: Notify::new(),
                task: Mutex::new(None),
            }),
        }
    }

    pub fn start(&self) {
        if self.inner.feed.is_none() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let me = self.clone();
        let task = runtime.spawn(async move {
            if let Install::App { bundle } = &me.inner.install {
                let bundle = bundle.clone();
                let _ = tokio::task::spawn_blocking(move || releases::prune_retired_bundles(&bundle)).await;
            }
            tokio::select! {
                _ = tokio::time::sleep(FIRST_CHECK) => {}
                _ = me.inner.wake.notified() => {}
            }
            let mut failures = 0usize;
            loop {
                let wait = match me.check().await {
                    Ok(_) => {
                        failures = 0;
                        EVERY
                    }
                    Err(error) => {
                        tracing::info!(%error, "app updates: check failed");
                        failures += 1;
                        RETRY[(failures - 1).min(RETRY.len() - 1)]
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = me.inner.wake.notified() => {}
                }
            }
        });
        *self.inner.task.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(task);
    }

    pub async fn shutdown(&self) {
        let task = self.inner.task.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(task) = task {
            task.abort();
        }
    }

    pub fn watch(&self) -> watch::Receiver<AppUpdateStatus> {
        self.inner.tx.subscribe()
    }

    pub fn snapshot(&self) -> AppUpdateStatus {
        self.inner.tx.borrow().clone()
    }

    fn set(&self, change: impl FnOnce(&mut AppUpdateStatus)) {
        self.inner.tx.send_if_modified(|status| {
            let before = status.clone();
            change(status);
            *status != before
        });
    }

    fn restart_kind(&self) -> &'static str {
        match &self.inner.install {
            Install::App { .. } => "app",
            Install::Managed { .. } if releases::systemd_unit().is_some() => "service",
            Install::Managed { .. } if self.inner.managed_by_app => "app",
            _ => "manual",
        }
    }

    /// Asks for the newest release now (skipped while an update is being applied).
    pub async fn check(&self) -> Result<AppUpdateStatus, String> {
        let Some(feed) = self.inner.feed.clone() else {
            return Ok(self.snapshot());
        };
        let Ok(_work) = self.inner.work.try_lock() else {
            return Ok(self.snapshot());
        };
        if self.snapshot().phase == Phase::Restarting {
            return Ok(self.snapshot());
        }
        self.refresh(&feed).await?;
        Ok(self.snapshot())
    }

    async fn refresh(&self, feed: &releases::Feed) -> Result<(), String> {
        let before = self.snapshot().phase;
        self.set(|s| s.phase = Phase::Checking);
        let manifest = match releases::fetch_manifest(feed).await {
            Ok(manifest) => manifest,
            Err(error) => {
                let quiet = if matches!(before, Phase::Checking | Phase::Failed) { Phase::Idle } else { before };
                self.set(|s| s.phase = quiet);
                return Err(format!("{error:#}"));
            }
        };
        let latest = manifest.version.trim().to_owned();
        let checked_at = Some(now_secs());
        if !releases::newer(&latest, &self.inner.version) {
            *self.inner.staged.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            let dir = self.inner.updates_dir.clone();
            tokio::task::spawn_blocking(move || releases::prune_stages(&dir, None));
            self.set(|s| {
                s.phase = Phase::UpToDate;
                s.latest = Some(latest);
                s.can_apply = false;
                s.restart = None;
                s.message = None;
                s.progress = None;
                s.checked_at = checked_at;
            });
            return Ok(());
        }
        let offer = |s: &mut AppUpdateStatus, message: Option<String>| {
            s.phase = Phase::Available;
            s.latest = Some(latest.clone());
            s.can_apply = false;
            s.restart = None;
            s.progress = None;
            s.message = message;
            s.checked_at = checked_at;
        };
        if let Some(blocker) = &self.inner.blocker {
            self.set(|s| offer(s, Some(blocker.clone())));
            return Ok(());
        }
        if !self.inner.install.updates_itself() {
            self.set(|s| offer(s, None));
            return Ok(());
        }
        let plan = self.inner.install.plan(&latest).filter(|(file, _)| manifest.sha256_of(file).is_some());
        let Some((file, payload)) = plan else {
            self.set(|s| {
                offer(s, Some(format!("The {latest} release has no build for this device.")));
                s.manual = Some(releases::RELEASES_PAGE.into());
            });
            return Ok(());
        };
        let staged_already = self
            .inner
            .staged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|staged| staged.version == latest && staged.path.exists());
        if staged_already {
            let restart = self.restart_kind();
            self.set(|s| {
                s.phase = Phase::Ready;
                s.latest = Some(latest.clone());
                s.can_apply = true;
                s.restart = Some(restart.into());
                s.checked_at = checked_at;
            });
            return Ok(());
        }
        self.set(|s| {
            s.phase = Phase::Downloading;
            s.latest = Some(latest.clone());
            s.progress = Some(0.0);
            s.message = None;
            s.checked_at = checked_at;
        });
        let me = self.clone();
        let mut said = 0.0f32;
        let staged = releases::stage(
            releases::Stage {
                feed,
                manifest: &manifest,
                updates_dir: &self.inner.updates_dir,
                file: &file,
                payload: &payload,
                check_signature: matches!(payload, Payload::MacApp { .. }),
            },
            move |have, total| {
                let Some(total) = total.filter(|t| *t > 0) else { return };
                let now = (have as f32 / total as f32).clamp(0.0, 1.0);
                if now - said >= 0.02 || now >= 1.0 {
                    said = now;
                    me.set(|s| s.progress = Some(now));
                }
            },
        )
        .await;
        match staged {
            Ok(staged) => {
                *self.inner.staged.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(staged);
                let restart = self.restart_kind();
                self.set(|s| {
                    s.phase = Phase::Ready;
                    s.can_apply = true;
                    s.restart = Some(restart.into());
                    s.progress = None;
                    s.message = None;
                });
                Ok(())
            }
            Err(error) => {
                let message = format!("Couldn't download Zeronium {latest}: {error:#}");
                self.set(|s| {
                    s.phase = Phase::Failed;
                    s.can_apply = true;
                    s.progress = None;
                    s.message = Some(message.clone());
                });
                Err(message)
            }
        }
    }

    /// Installs the staged release (downloading it first if it isn't yet).
    /// `local`: asked by the app on this device, the only one that may swap its bundle.
    pub async fn apply(&self, local: bool) -> Result<AppUpdateApplied, String> {
        if !self.inner.install.updates_itself() {
            let how = self.inner.install.manual().unwrap_or_default();
            return Err(format!("This Zeronium wasn't installed from a release, so it doesn't update itself. {how}").trim().to_owned());
        }
        if let Some(blocker) = &self.inner.blocker {
            return Err(blocker.clone());
        }
        if matches!(self.inner.install, Install::App { .. }) && !local {
            return Err("Open Zeronium on that Mac and restart it there to update.".into());
        }
        let _work = self.inner.work.lock().await;
        let staged = self.inner.staged.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let staged = match staged {
            Some(staged) => staged,
            None => {
                let feed = self.inner.feed.clone().ok_or("Updates are off on this device.")?;
                self.refresh(&feed).await?;
                self.inner
                    .staged
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .ok_or("Zeronium is up to date.")?
            }
        };
        self.set(|s| {
            s.phase = Phase::Installing;
            s.message = None;
        });
        let installed = match &self.inner.install {
            Install::App { bundle } => {
                let (from, to) = (staged.path.clone(), bundle.clone());
                tokio::task::spawn_blocking(move || releases::apply_mac(&from, &to))
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))
                    .and_then(|r| r)
            }
            _ => releases::apply_package(&staged.path).await,
        };
        if let Err(error) = installed {
            let message = format!("Couldn't install Zeronium {}: {error:#}", staged.version);
            self.set(|s| {
                s.phase = Phase::Failed;
                s.message = Some(message.clone());
            });
            return Err(message);
        }
        *self.inner.staged.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let dir = self.inner.updates_dir.clone();
        tokio::task::spawn_blocking(move || releases::prune_stages(&dir, None));
        let restart = self.restart_kind();
        let version = staged.version.clone();
        self.set(|s| {
            s.phase = Phase::Restarting;
            s.can_apply = false;
            s.restart = Some(restart.into());
            s.message = (restart == "manual").then(|| format!("Zeronium {version} is installed. Restart Zeronium to start it."));
        });
        if restart == "service"
            && let Some(unit) = releases::systemd_unit()
        {
            let me = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(RESTART_AFTER).await;
                tracing::info!(unit, "app updates: restarting into the new version");
                if let Err(error) = releases::restart_unit(&unit) {
                    me.set(|s| s.message = Some(format!("{error:#}. Restart {unit} to start the new version.")));
                }
            });
        }
        Ok(AppUpdateApplied { version: staged.version, restart: restart.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updates(install: Install, feed: Option<releases::Feed>, dir: &Path) -> AppUpdates {
        AppUpdates::with(install, feed, dir, false, true)
    }

    #[tokio::test]
    async fn a_checkout_build_never_asks() {
        let dir = tempfile::tempdir().unwrap();
        let off = updates(Install::Checkout, None, dir.path());
        assert_eq!(off.snapshot().phase, Phase::Off);
        assert_eq!(off.snapshot().install, AppInstall::Checkout);
        assert_eq!(off.check().await.unwrap().phase, Phase::Off);
        let error = off.apply(true).await.unwrap_err();
        assert!(error.contains("doesn't update itself"), "{error}");
    }

    #[tokio::test]
    async fn updates_turned_off_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let off = AppUpdates::with(Install::Other, None, dir.path(), false, false);
        let status = off.snapshot();
        assert_eq!(status.phase, Phase::Off);
        assert!(status.message.unwrap_or_default().contains("ZERONIUM_UPDATES=off"));
        assert_eq!(status.manual.as_deref(), Some(releases::INSTALL_COMMAND));
    }

    #[tokio::test]
    async fn an_unreachable_feed_leaves_no_failure_row() {
        let dir = tempfile::tempdir().unwrap();
        let feed = releases::Feed::at("http://127.0.0.1:9").unwrap();
        let u = updates(Install::Zinstall, Some(feed), dir.path());
        assert!(u.check().await.is_err());
        let status = u.snapshot();
        assert_eq!(status.phase, Phase::Idle);
        assert!(!status.show_update_notice());
    }

    #[tokio::test]
    async fn only_the_app_here_may_swap_its_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let app = Install::App { bundle: dir.path().join("Zeronium.app") };
        let u = updates(app, None, dir.path());
        let error = u.apply(false).await.unwrap_err();
        assert!(error.contains("on that Mac"), "{error}");
    }

    #[test]
    fn a_bundle_on_a_disk_image_or_translocated_can_t_update() {
        assert!(mac_blocker(Path::new("/Volumes/Zeronium/Zeronium.app")).is_some());
        assert!(mac_blocker(Path::new("/private/var/folders/x/AppTranslocation/y/d/Zeronium.app")).is_some());
        assert!(mac_blocker(Path::new("/Applications/Zeronium.app")).is_none());
    }
}
