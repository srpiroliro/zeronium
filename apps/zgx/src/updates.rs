use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::Duration,
};

use serde_json::{Value as Json, json};
use zeronium_proto::{
    AppInstall, AppUpdatePhase, AppUpdateStatus, HarnessId, HarnessUpdateFailureKind, HarnessUpdatePhase as Phase,
    HarnessUpdateStatus,
};
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, rpc::{Rpc, Watch}};
use crate::host_util::text;

const RETRY_MOST_SECS: u64 = 30;

#[derive(Default)]
struct Device {
    name: String,
    platform: String,
    reports_agents: bool,
    /// Answers `WatchAppUpdate`: Zeronium's own releases (`DIV-026`).
    reports_app: bool,
    online: bool,
    connected: bool,
    statuses: Vec<HarnessUpdateStatus>,
    app: Option<AppUpdateStatus>,
    wait_reasons: BTreeMap<String, String>,
    retries: u64,
    watches: Vec<Watch>,
}

#[derive(Default)]
struct Updates {
    shared: RefCell<Vec<Shared>>,
    devices: RefCell<BTreeMap<String, Device>>,
    here: RefCell<Option<String>>,
    rpc: RefCell<Option<Rpc>>,
    connection: Cell<u64>,
    list: RefCell<Option<crate::engine::lists::Listening>>,
    #[cfg(test)]
    published: Cell<u32>,
}

thread_local! {
    static UPDATES: Rc<Updates> = Rc::new(Updates::default());
}

pub fn install(host: &ScriptHost) {
    let updates = UPDATES.with(Rc::clone);
    updates.shared.borrow_mut().push(host.shared("updates", updates.value()));
    if updates.shared.borrow().len() == 1 {
        let weak = Rc::downgrade(&updates);
        engine::get().on_connect(move |rpc| {
            if let Some(updates) = weak.upgrade() {
                updates.connected(rpc);
            }
        });
    }
    let a = updates.clone();
    host.async_action("updates.run", move |args| {
        let a = a.clone();
        async move { a.run(args).await }
    });
}

impl Updates {
    fn connected(self: &Rc<Self>, rpc: &Rpc) {
        self.connection.set(self.connection.get() + 1);
        *self.rpc.borrow_mut() = Some(rpc.clone());
        for device in self.devices.borrow_mut().values_mut() {
            device.watches.clear();
            device.connected = false;
            device.retries = 0;
        }
        let weak = Rc::downgrade(self);
        let list = crate::engine::lists::listen(rpc, "WatchDevices", move |frame| {
            if let Some(updates) = weak.upgrade() {
                updates.heard_devices(frame.list);
            }
        });
        *self.list.borrow_mut() = Some(list);
        let (me, rpc) = (self.clone(), rpc.clone());
        engine::get().spawn(async move {
            if let Some(here) = engine::local_device(&rpc).await {
                *me.here.borrow_mut() = Some(here);
                me.publish();
            }
        });
    }

    fn heard_devices(self: &Rc<Self>, list: &Json) {
        let now = crate::sessions::now_seconds();
        let here = self.here.borrow().clone();
        let mut start = Vec::new();
        let mut changed = false;
        {
            let mut devices = self.devices.borrow_mut();
            let wanted: Vec<&Json> = list
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["id"].as_str().is_some())
                .collect();
            let before = devices.len();
            devices.retain(|id, _| wanted.iter().any(|d| d["id"].as_str() == Some(id)));
            changed |= devices.len() != before;
            for d in wanted {
                let id = d["id"].as_str().unwrap_or_default();
                let device = devices.entry(id.to_owned()).or_insert_with(|| {
                    changed = true;
                    Device::default()
                });
                let was = (device.name.clone(), device.platform.clone(), device.reports_agents, device.online, device.connected);
                let reported = (device.reports_agents, device.reports_app);
                device.name = d["name"].as_str().unwrap_or("Device").to_owned();
                device.platform = d["platform"].as_str().unwrap_or_default().to_owned();
                let can = |capability: &str| {
                    d["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c.as_str() == Some(capability)))
                };
                device.reports_agents =
                    here.as_deref() == Some(id) || can(zeronium_proto::capabilities::HARNESS_UPDATES_V1);
                // Only by its capability, here too: an older engine would end the
                // watch, and with it this device's agent watch, over and over.
                device.reports_app = can(zeronium_proto::capabilities::APP_UPDATES_V1);
                if !device.reports_app {
                    device.app = None;
                }
                let seen = d["lastSeenAt"].as_str().and_then(crate::sessions::unix_seconds);
                device.online = here.as_deref() == Some(id)
                    || seen.is_some_and(|at| now - at <= crate::sessions::ONLINE_SECS);
                if !device.online {
                    device.watches.clear();
                    device.connected = false;
                } else if device.watches.is_empty() || reported != (device.reports_agents, device.reports_app) {
                    // A device that came back as a newer Zeronium may answer more now.
                    device.watches.clear();
                    start.push(id.to_owned());
                }
                changed |= was != (device.name.clone(), device.platform.clone(), device.reports_agents, device.online, device.connected)
                    || reported.1 != device.reports_app;
            }
        }
        for id in start {
            self.watch_device(&id);
        }
        if changed {
            self.publish();
        }
    }

    fn addressed(&self, device: &str, mut params: Json) -> Json {
        if !device.is_empty()
            && self.here.borrow().as_deref() != Some(device)
            && let Some(object) = params.as_object_mut()
        {
            object.insert("targetDeviceId".into(), json!(device));
        }
        params
    }

    fn watch_device(self: &Rc<Self>, id: &str) {
        let Some(rpc) = self.rpc.borrow().clone() else { return };
        let connection = self.connection.get();
        let mut watches = Vec::new();
        let reports_agents = self.devices.borrow().get(id).is_some_and(|d| d.reports_agents);
        let reports_app = self.devices.borrow().get(id).is_some_and(|d| d.reports_app);
        if reports_app {
            let (weak, device) = (Rc::downgrade(self), id.to_owned());
            let (ended, gone) = (weak.clone(), device.clone());
            watches.push(rpc.watch_ending(
                "WatchAppUpdate",
                self.addressed(id, json!({})),
                move |item| {
                    let Some(me) = weak.upgrade() else { return };
                    let Ok(status) = serde_json::from_value::<AppUpdateStatus>(item) else { return };
                    if let Some(d) = me.devices.borrow_mut().get_mut(&device) {
                        d.app = Some(status);
                        d.connected = true;
                        d.retries = 0;
                    }
                    me.publish();
                },
                move |why| {
                    if let Some(me) = ended.upgrade() {
                        me.ended(&gone, connection, &why);
                    }
                },
            ));
        }
        if reports_agents {
            let (weak, device) = (Rc::downgrade(self), id.to_owned());
            let (ended, gone) = (weak.clone(), device.clone());
            watches.push(rpc.watch_ending(
                "WatchHarnessUpdates",
                self.addressed(id, json!({})),
                move |item| {
                    let Some(me) = weak.upgrade() else { return };
                    let wait_reasons = wait_reasons_of(&item);
                    let Ok(statuses) = serde_json::from_value::<Vec<HarnessUpdateStatus>>(item) else { return };
                    if let Some(d) = me.devices.borrow_mut().get_mut(&device) {
                        d.statuses = statuses;
                        d.wait_reasons = wait_reasons;
                        d.connected = true;
                        d.retries = 0;
                    }
                    me.publish();
                },
                move |why| {
                    if let Some(me) = ended.upgrade() {
                        me.ended(&gone, connection, &why);
                    }
                },
            ));
        }
        if let Some(d) = self.devices.borrow_mut().get_mut(id) {
            d.watches = watches;
        }
    }

    fn ended(self: &Rc<Self>, id: &str, connection: u64, why: &str) {
        let wait = {
            let mut devices = self.devices.borrow_mut();
            let Some(d) = devices.get_mut(id) else { return };
            d.connected = false;
            d.watches.clear();
            d.retries += 1;
            eprintln!("zeronium-zgx: updates: {} stopped answering: {why}", d.name);
            (1u64 << d.retries.min(5)).min(RETRY_MOST_SECS)
        };
        self.publish();
        let (me, id) = (self.clone(), id.to_owned());
        engine::get().spawn(async move {
            zgx::timer::sleep(Duration::from_secs(wait)).await;
            let again = me.connection.get() == connection
                && me.devices.borrow().get(&id).is_some_and(|d| d.online && d.watches.is_empty());
            if again {
                me.watch_device(&id);
            }
        });
    }

    async fn run(&self, args: Value) -> Result<Value, String> {
        let field = |key: &str| args.field(key).map(text).unwrap_or_default();
        let device = field("device");
        if field("kind") == "zeronium" {
            return self.run_zeronium(&device, &field("action")).await;
        }
        let method = method_of(&field("action")).ok_or("unknown")?;
        let params = self.addressed(&device, json!({ "harness": field("harness") }));
        match engine::get().call(method, params).await {
            Ok(_) => Ok(Value::Nil),
            Err(error) => {
                let error = error.to_string();
                eprintln!("zeronium-zgx: updates: {method} on {device}: {error}");
                Err(error)
            }
        }
    }

    /// Zeronium's own update on `device` ("" or this device's id: here). Restarting
    /// here swaps the app's bundle, stops its engine, and answers `{ relaunch = true }`
    /// for the interface to relaunch the app (`app.relaunch`) into the new version.
    async fn run_zeronium(&self, device: &str, action: &str) -> Result<Value, String> {
        let here = device.is_empty() || self.here.borrow().as_deref() == Some(device);
        let method = match action {
            "restart" | "update" => "ApplyAppUpdate",
            "retry" | "check" => "CheckAppUpdate",
            _ => return Err("unknown".into()),
        };
        let reply = engine::get().call(method, self.addressed(device, json!({}))).await.map_err(|error| {
            eprintln!("zeronium-zgx: updates: {method} on {}: {error}", if here { "this device" } else { device });
            error
        })?;
        if method == "ApplyAppUpdate" && here && reply["restart"].as_str() == Some("app") {
            eprintln!("zeronium-zgx: updates: Zeronium {} is in place; restarting", reply["version"].as_str().unwrap_or("?"));
            if let Err(error) = engine::get().stop().await {
                eprintln!("zeronium-zgx: updates: the engine didn't stop ({error}); the new app starts it once it does");
            }
            return Ok(Value::record([("relaunch", Value::Bool(true))]));
        }
        Ok(Value::Nil)
    }

    fn publish(&self) {
        #[cfg(test)]
        self.published.set(self.published.get() + 1);
        let value = self.value();
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }

    fn value(&self) -> Value {
        let here = self.here.borrow();
        let devices = self.devices.borrow();
        let mut order: Vec<(&String, &Device)> = devices.iter().collect();
        order.sort_by_key(|(id, d)| (Some(id.as_str()) != here.as_deref(), d.name.clone()));
        let mut rows = Vec::new();
        let mut this_app = None;
        for (id, d) in &order {
            let is_here = Some(id.as_str()) == here.as_deref();
            if is_here {
                this_app = d.app.as_ref().map(app_record);
            }
            if let Some(status) = d.app.as_ref().filter(|s| s.show_update_notice()) {
                rows.push(zeronium_row(id, d, is_here, status));
            }
            rows.extend(d.statuses.iter().filter(|s| s.show_update_notice()).map(|s| agent_row(id, d, is_here, s)));
        }
        let mut fields = vec![("rows", Value::List(rows.into()))];
        if let Some(app) = this_app {
            fields.push(("app", app));
        }
        Value::record(fields)
    }
}

fn app_phase_word(phase: AppUpdatePhase) -> &'static str {
    match phase {
        AppUpdatePhase::Off => "off",
        AppUpdatePhase::Idle => "idle",
        AppUpdatePhase::UpToDate => "current",
        AppUpdatePhase::Available => "available",
        AppUpdatePhase::Downloading => "downloading",
        AppUpdatePhase::Ready => "ready",
        AppUpdatePhase::Installing => "installing",
        AppUpdatePhase::Restarting => "restarting",
        AppUpdatePhase::Failed => "failed",
        _ => "checking",
    }
}

/// This device's own update, for Settings → About: `{ phase, version, latest?, message?, checked_at? }`.
fn app_record(status: &AppUpdateStatus) -> Value {
    let mut fields = vec![
        ("phase", Value::from(app_phase_word(status.phase))),
        ("version", Value::from(status.version.as_str())),
        ("checks", Value::Bool(status.phase != AppUpdatePhase::Off)),
    ];
    if let Some(latest) = &status.latest {
        fields.push(("latest", Value::from(latest.as_str())));
    }
    if let Some(message) = &status.message {
        fields.push(("message", Value::from(message.as_str())));
    }
    if let Some(at) = status.checked_at {
        fields.push(("checked_at", Value::from(at as f64)));
    }
    if let Some(progress) = status.progress {
        fields.push(("progress", Value::from(f64::from(progress))));
    }
    Value::record(fields)
}

/// What the row offers: restart this app, update another device, the command to run there, or a retry.
fn app_action(status: &AppUpdateStatus, here: bool) -> Option<&'static str> {
    let app_elsewhere = !here && status.install == AppInstall::App;
    match status.phase {
        AppUpdatePhase::Ready if here && status.restart.as_deref() == Some("app") => Some("restart"),
        AppUpdatePhase::Ready | AppUpdatePhase::Available if status.can_apply && !app_elsewhere => Some("update"),
        AppUpdatePhase::Available
            if !status.can_apply && status.install != AppInstall::Nix && status.manual.is_some() =>
        {
            Some("copy")
        }
        AppUpdatePhase::Failed if status.can_apply && !app_elsewhere => Some("retry"),
        AppUpdatePhase::Failed => Some("check"),
        _ => None,
    }
}

fn app_message(status: &AppUpdateStatus, here: bool, device: &str) -> Option<String> {
    let latest = status.latest.as_deref().unwrap_or_default();
    match status.phase {
        AppUpdatePhase::Downloading => status
            .progress
            .map(|p| format!("Downloading {latest}… {}%", (p.clamp(0.0, 1.0) * 100.0).round() as u32)),
        AppUpdatePhase::Ready if !here && status.install == AppInstall::App => {
            Some(format!("{latest} is ready. Restart Zeronium on {device} to finish"))
        }
        AppUpdatePhase::Available if status.install == AppInstall::Nix => {
            Some(format!("{} → {latest} · updated through Nix", status.version))
        }
        AppUpdatePhase::Available if status.install == AppInstall::Zinstall => {
            Some(format!("{} → {latest} · update with zinstall", status.version))
        }
        _ => status.message.clone(),
    }
}

fn zeronium_row(id: &str, d: &Device, here: bool, status: &AppUpdateStatus) -> Value {
    // Ready elsewhere is, from here, an update to start: say so, not "restart to finish".
    let phase = match status.phase {
        AppUpdatePhase::Ready if !here => "available",
        phase => app_phase_word(phase),
    };
    let mut fields = vec![
        ("id", Value::from(format!("{id}:zeronium").as_str())),
        ("device", Value::from(id)),
        ("device_name", Value::from(d.name.as_str())),
        ("here", Value::Bool(here)),
        ("connected", Value::Bool(d.online && d.connected)),
        ("kind", Value::from("zeronium")),
        ("harness", Value::from("zeronium")),
        ("name", Value::from("Zeronium")),
        ("phase", Value::from(phase)),
        (
            "active",
            Value::Bool(matches!(
                status.phase,
                AppUpdatePhase::Downloading | AppUpdatePhase::Installing | AppUpdatePhase::Restarting
            )),
        ),
        ("installed", Value::from(status.version.as_str())),
    ];
    if let Some(latest) = &status.latest {
        fields.push(("latest", Value::from(latest.as_str())));
    }
    if let Some(message) = app_message(status, here, &d.name) {
        fields.push(("message", Value::from(message.as_str())));
    }
    if let Some(action) = app_action(status, here) {
        fields.push(("action", Value::from(action)));
        if action == "copy"
            && let Some(command) = &status.manual
        {
            fields.push(("manual_command", Value::from(command.as_str())));
        }
    }
    Value::record(fields)
}

fn wait_reasons_of(item: &Json) -> BTreeMap<String, String> {
    item.as_array()
        .into_iter()
        .flatten()
        .filter_map(|status| {
            let reason = status["waitReason"].as_str().filter(|r| !r.trim().is_empty())?;
            Some((status["harness"].as_str()?.to_owned(), reason.to_owned()))
        })
        .collect()
}

fn method_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "update" | "retry" => "ApplyHarnessUpdate",
        "cancel" => "CancelHarnessUpdate",
        "check" => "CheckHarnessUpdates",
        _ => return None,
    })
}

fn agent_row(id: &str, d: &Device, here: bool, status: &HarnessUpdateStatus) -> Value {
    let harness = harness_wire(&status.harness);
    let mut fields = vec![
        ("id", Value::from(format!("{id}:{harness}").as_str())),
        ("device", Value::from(id)),
        ("device_name", Value::from(d.name.as_str())),
        ("here", Value::Bool(here)),
        ("connected", Value::Bool(d.online && d.connected)),
        ("kind", Value::from("agent")),
        ("harness", Value::from(harness.as_str())),
        ("name", Value::from(agent_name(&status.harness))),
        ("phase", Value::from(phase_word(status.phase))),
        ("active", Value::Bool(active(status))),
    ];
    if let Some(mark) = crate::agents::glyph(&harness) {
        fields.push(("mark", Value::from(mark.as_str())));
    }
    if let Some(icon) = crate::agents::registry_icon(&harness) {
        fields.push(("agent_icon", Value::from(icon.as_str())));
    }
    if let Some(v) = &status.installed_version {
        fields.push(("installed", Value::from(v.as_str())));
    }
    if let Some(v) = &status.latest_version {
        fields.push(("latest", Value::from(v.as_str())));
    }
    let waiting = (status.phase == Phase::WaitingForIdle).then(|| d.wait_reasons.get(&harness).cloned()).flatten();
    if let Some(message) = waiting.or_else(|| message_of(status)) {
        fields.push(("message", Value::from(message.as_str())));
    }
    if let Some(action) = action_of(status) {
        fields.push(("action", Value::from(action)));
    }
    Value::record(fields)
}

fn harness_wire(harness: &HarnessId) -> String {
    serde_json::to_value(harness).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn agent_name(harness: &HarnessId) -> &str {
    match harness {
        HarnessId::ClaudeCode => "Claude Code",
        HarnessId::Codex => "Codex",
        HarnessId::Cursor => "Cursor",
        HarnessId::Devin => "Devin",
        HarnessId::Grok => "Grok",
        HarnessId::Hermes => "Hermes",
        HarnessId::Fx => "fx",
        HarnessId::Pi => "Pi",
        HarnessId::Opencode => "OpenCode",
        HarnessId::Antigravity => "Antigravity",
        HarnessId::Muse => "Muse Code",
        HarnessId::Mock => "Mock",
        HarnessId::Registry(agent) => agent.registry_id(),
    }
}

fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Available => "available",
        Phase::WaitingForIdle => "waiting",
        Phase::Preparing => "preparing",
        Phase::Downloading => "downloading",
        Phase::Installing => "installing",
        Phase::Verifying => "verifying",
        Phase::Updated => "updated",
        Phase::Failed => "failed",
        _ => "checking",
    }
}

fn active(status: &HarnessUpdateStatus) -> bool {
    matches!(
        status.phase,
        Phase::WaitingForIdle | Phase::Preparing | Phase::Downloading | Phase::Installing | Phase::Verifying
    )
}

fn install_failed(status: &HarnessUpdateStatus) -> bool {
    status.error.as_ref().is_some_and(|error| error.kind == HarnessUpdateFailureKind::Install)
}

fn action_of(status: &HarnessUpdateStatus) -> Option<&'static str> {
    match status.phase {
        Phase::Available if status.can_apply => Some("update"),
        Phase::Available => Some("steps"),
        Phase::WaitingForIdle | Phase::Preparing | Phase::Downloading => Some("cancel"),
        Phase::Failed if status.can_apply && install_failed(status) => Some("retry"),
        Phase::Failed => Some("check"),
        _ => None,
    }
}

fn message_of(status: &HarnessUpdateStatus) -> Option<String> {
    match status.phase {
        Phase::Downloading => status.progress.as_ref().and_then(|p| p.message.clone()),
        Phase::Failed => status.error.as_ref().map(|e| e.message.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(phase: &str, can_apply: bool) -> HarnessUpdateStatus {
        serde_json::from_value(json!({
            "harness": "codex", "phase": phase, "can_apply": can_apply,
            "canApply": can_apply, "installedVersion": "1.0", "latestVersion": "1.1",
            "installed_version": "1.0", "latest_version": "1.1",
        }))
        .unwrap()
    }

    #[test]
    fn a_device_s_heartbeat_publishes_nothing() {
        let updates = Rc::new(Updates::default());
        *updates.here.borrow_mut() = Some("mac".into());
        let now = crate::sessions::now_seconds();
        let at = crate::sessions::rfc3339;
        let list = |box_name: &str, box_seen: i64| json!([
            { "id": "mac", "name": "Mac", "platform": "macos", "lastSeenAt": at(now) },
            { "id": "box", "name": box_name, "platform": "linux", "lastSeenAt": at(box_seen) },
        ]);
        updates.heard_devices(&list("Box", now - 3));
        let first = updates.published.get();
        assert_eq!(first, 1);
        updates.heard_devices(&list("Box", now));
        updates.heard_devices(&list("Box", now));
        assert_eq!(updates.published.get(), first, "a beat moves nothing");
        updates.heard_devices(&list("Build box", now));
        assert_eq!(updates.published.get(), first + 1);
        updates.heard_devices(&list("Build box", now - 600));
        assert_eq!(updates.published.get(), first + 2, "gone quiet");
        assert!(!updates.devices.borrow()["box"].online);
        updates.heard_devices(&json!([{ "id": "mac", "name": "Mac", "platform": "macos", "lastSeenAt": at(now) }]));
        assert_eq!(updates.published.get(), first + 3, "gone");
    }

    #[test]
    fn a_row_offers_what_the_shipping_app_s_does() {
        assert_eq!(action_of(&status("available", true)), Some("update"));
        assert_eq!(action_of(&status("available", false)), Some("steps"));
        assert_eq!(action_of(&status("downloading", true)), Some("cancel"));
        assert_eq!(action_of(&status("installing", true)), None);
        assert_eq!(action_of(&status("failed", false)), Some("check"));
        assert!(active(&status("verifying", true)));
        assert!(!active(&status("available", true)));
    }

    fn app(phase: &str, install: &str, can_apply: bool, restart: Option<&str>) -> AppUpdateStatus {
        serde_json::from_value(json!({
            "version": "0.3.29", "latest": "0.3.30", "phase": phase, "install": install,
            "canApply": can_apply, "restart": restart,
        }))
        .unwrap()
    }

    #[test]
    fn zeronium_rows_offer_what_each_install_can_do() {
        assert_eq!(app_action(&app("ready", "app", true, Some("app")), true), Some("restart"), "this Mac, downloaded");
        assert_eq!(app_action(&app("ready", "app", true, Some("app")), false), None, "another Mac restarts itself");
        assert_eq!(app_action(&app("ready", "managed", true, Some("service")), false), Some("update"), "a Linux server");
        assert_eq!(app_action(&app("available", "managed", true, None), false), Some("update"));
        assert_eq!(app_action(&app("downloading", "managed", true, None), false), None);
        let mut zinstall = app("available", "zinstall", false, None);
        zinstall.manual = Some("zinstall --pull".into());
        assert_eq!(app_action(&zinstall, false), Some("copy"));
        let mut nix = app("available", "nix", false, None);
        nix.manual = Some("Update Zeronium through this machine's Nix configuration".into());
        assert_eq!(app_action(&nix, false), None, "nothing to copy on NixOS");
        assert_eq!(app_action(&app("failed", "managed", true, None), false), Some("retry"));
        assert_eq!(app_action(&app("failed", "zinstall", false, None), false), Some("check"));
    }

    #[test]
    fn a_ready_update_elsewhere_reads_as_one_to_start() {
        let d = Device { name: "base".into(), online: true, connected: true, ..Device::default() };
        let row = zeronium_row("b", &d, false, &app("ready", "managed", true, Some("service")));
        let field = |row: &Value, key: &str| row.field(key).map(text);
        assert_eq!(field(&row, "id").as_deref(), Some("b:zeronium"));
        assert_eq!(field(&row, "kind").as_deref(), Some("zeronium"));
        assert_eq!(field(&row, "phase").as_deref(), Some("available"));
        assert_eq!(field(&row, "action").as_deref(), Some("update"));
        let here = zeronium_row("m", &d, true, &app("ready", "app", true, Some("app")));
        assert_eq!(field(&here, "phase").as_deref(), Some("ready"));
        assert_eq!(field(&here, "action").as_deref(), Some("restart"));
        let mac = zeronium_row("m2", &Device { name: "studio".into(), ..Device::default() }, false, &app("ready", "app", true, Some("app")));
        assert!(field(&mac, "message").unwrap_or_default().contains("on studio"));
        let mut zinstall = app("available", "zinstall", false, None);
        zinstall.manual = Some("zinstall --pull".into());
        let row = zeronium_row("e", &d, false, &zinstall);
        assert_eq!(field(&row, "manual_command").as_deref(), Some("zinstall --pull"));
    }

    #[test]
    fn this_device_s_own_status_rides_along_and_rows_follow_it() {
        let updates = Rc::new(Updates::default());
        *updates.here.borrow_mut() = Some("mac".into());
        updates.devices.borrow_mut().insert(
            "mac".into(),
            Device { name: "Mac".into(), online: true, connected: true, reports_app: true, ..Device::default() },
        );
        assert!(updates.value().field("app").is_none(), "nothing heard yet");
        let mut current = app("upToDate", "app", false, None);
        current.checked_at = Some(10);
        updates.devices.borrow_mut().get_mut("mac").unwrap().app = Some(current);
        let value = updates.value();
        assert_eq!(value.field("app").and_then(|a| a.field("phase")).map(text).as_deref(), Some("current"));
        assert!(matches!(value.field("rows"), Some(Value::List(rows)) if rows.is_empty()), "up to date: no row");
        updates.devices.borrow_mut().get_mut("mac").unwrap().app = Some(app("ready", "app", true, Some("app")));
        let value = updates.value();
        let Some(Value::List(rows)) = value.field("rows") else { panic!("rows") };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].field("action").map(text).as_deref(), Some("restart"));
    }

    #[test]
    fn an_app_update_watch_starts_only_on_a_device_that_says_it_can() {
        let updates = Rc::new(Updates::default());
        *updates.here.borrow_mut() = Some("mac".into());
        let now = crate::sessions::now_seconds();
        let at = crate::sessions::rfc3339;
        updates.heard_devices(&json!([
            { "id": "mac", "name": "Mac", "platform": "macos", "lastSeenAt": at(now),
              "capabilities": [zeronium_proto::capabilities::APP_UPDATES_V1] },
            { "id": "old", "name": "Old", "platform": "linux", "lastSeenAt": at(now), "capabilities": [] },
        ]));
        let devices = updates.devices.borrow();
        assert!(devices["mac"].reports_app);
        assert!(!devices["old"].reports_app, "an older engine is never asked");
    }

    #[test]
    fn an_agent_waiting_says_why_in_the_engine_s_words() {
        let item = json!([{ "harness": "codex", "phase": "waitingForIdle",
                            "waitReason": "Waiting for running chats to finish." },
                          { "harness": "grok", "phase": "available" }]);
        let reasons = wait_reasons_of(&item);
        assert_eq!(reasons.get("codex").map(String::as_str), Some("Waiting for running chats to finish."));
        assert_eq!(reasons.len(), 1);
        let mut d = Device { name: "metal".into(), wait_reasons: reasons, ..Device::default() };
        let mut waiting = status("available", true);
        waiting.phase = Phase::WaitingForIdle;
        assert_eq!(agent_row("m", &d, false, &waiting).field("message").map(text).as_deref(),
                   Some("Waiting for running chats to finish."));
        d.wait_reasons.clear();
        assert!(agent_row("m", &d, false, &waiting).field("message").is_none());
    }
}
