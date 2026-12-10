use std::{cell::RefCell, rc::Rc};

use serde_json::json;
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine;

pub const APP_VERSION: &str = env!("ZERONIUM_APP_VERSION");

#[derive(Default)]
struct About {
    engine_version: RefCell<Option<String>>,
    build: RefCell<Option<String>>,
    shared: RefCell<Vec<Shared>>,
}

thread_local! {
    static ABOUT: Rc<About> = Rc::default();
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    engine::install(cx);
    let about = ABOUT.with(Rc::clone);
    if about.shared.borrow().is_empty() {
        start(&about);
    }
    about.shared.borrow_mut().push(host.shared("about", about.value()));
}

fn start(about: &Rc<About>) {
    let weak = Rc::downgrade(about);
    engine::get().on_connect(move |rpc| {
        let Some(about) = weak.upgrade() else { return };
        let (me, rpc) = (about.clone(), rpc.clone());
        engine::get().spawn(async move {
            if let Ok(info) = rpc.call("EngineInfo", json!({})).await {
                *me.engine_version.borrow_mut() = info["version"].as_str().map(Into::into);
                *me.build.borrow_mut() = info["build"].as_str().map(Into::into);
                me.publish();
            }
        });
    });
}

impl About {
    fn value(&self) -> Value {
        let mut fields = vec![
            ("app_version", Value::from(APP_VERSION)),
            ("app_build", Value::from(app_build().as_str())),
        ];
        if let Some(v) = self.engine_version.borrow().as_deref() {
            fields.push(("engine_version", Value::from(v)));
        }
        if let Some(b) = self.build.borrow().as_deref() {
            fields.push(("engine_build", Value::from(b)));
        }
        Value::record(fields)
    }

    fn publish(&self) {
        let value = self.value();
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }
}

fn app_build() -> String {
    std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(String::new, |d| d.as_secs().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_app_version_without_self_updater() {
        let about = About::default();
        let value = about.value();
        assert_eq!(
            value.field("app_version").map(|v| v.to_json()).as_deref(),
            Some(format!("\"{APP_VERSION}\"").as_str())
        );
    }
}
