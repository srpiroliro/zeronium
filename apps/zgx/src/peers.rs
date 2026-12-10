use std::{cell::RefCell, rc::Rc};

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::host_util::text;
use crate::engine::{self, rpc::Watch};

#[derive(Default)]
struct Peers {
    shared: RefCell<Vec<Shared>>,
    watch: RefCell<Option<Watch>>,
    info: RefCell<Json>,
    list: RefCell<Json>,
    state: RefCell<&'static str>,
}

thread_local! {
    static PEERS: Rc<Peers> = Rc::new(Peers::new());
}

impl Peers {
    fn new() -> Self {
        Self {
            shared: RefCell::default(),
            watch: RefCell::default(),
            info: RefCell::new(Json::Null),
            list: RefCell::new(Json::Array(Vec::new())),
            state: RefCell::new("loading"),
        }
    }

    fn value(&self) -> Value {
        Value::record([
            ("state", Value::from(*self.state.borrow())),
            ("info", json_to_value(&self.info.borrow())),
            ("list", json_to_value(&self.list.borrow())),
        ])
    }

    fn publish(&self) {
        let value = self.value();
        for slot in self.shared.borrow().iter() {
            slot.set(value.clone());
        }
    }

    fn follow(self: Rc<Self>) {
        let weak = Rc::downgrade(&self);
        engine::get().on_connect(move |rpc| {
            let Some(peers) = weak.upgrade() else { return };
            let heard = Rc::downgrade(&peers);
            let watch = rpc.watch("WatchPeers", json!({}), move |item| {
                if let Some(peers) = heard.upgrade() {
                    *peers.list.borrow_mut() = item;
                    *peers.state.borrow_mut() = "ready";
                    peers.publish();
                }
            });
            *peers.watch.borrow_mut() = Some(watch);

            // Also fetch local peer info on connect.
            let info_peers = peers.clone();
            let call = rpc.call("PeerInfo", json!({}));
            engine::get().spawn(async move {
                if let Ok(info) = call.await {
                    *info_peers.info.borrow_mut() = info;
                    info_peers.publish();
                }
            });
        });
    }
}

pub fn install(_cx: &mut WindowContext, host: &ScriptHost) {
    let peers = PEERS.with(Rc::clone);
    peers
        .shared
        .borrow_mut()
        .push(host.shared("peers", peers.value()));
    if peers.watch.borrow().is_none() {
        peers.clone().follow();
    }

    let p = peers.clone();
    host.async_action("peers.refresh_info", move |_| {
        let p = p.clone();
        async move {
            let info = call("PeerInfo", json!({})).await?;
            *p.info.borrow_mut() = info.clone();
            p.publish();
            Ok(json_to_value(&info))
        }
    });

    host.async_action("peers.create_pairing", move |args| {
        let ttl = args
            .field("ttl_secs")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.0)
            .map(|n| n as u64);
        let label = args.field("label").map(text).filter(|s| !s.is_empty());
        async move {
            let mut params = serde_json::Map::new();
            if let Some(ttl) = ttl {
                params.insert("ttlSecs".into(), json!(ttl));
            }
            if let Some(label) = label {
                params.insert("label".into(), json!(label));
            }
            let mut reply = call("CreatePairing", Json::Object(params)).await?;
            if let Some(uri) = reply.get("uri").and_then(Json::as_str).map(str::to_owned)
                && let Some(svg) = render_qr_svg(&uri)
                && let Some(obj) = reply.as_object_mut()
            {
                obj.insert("qrSvg".into(), Json::String(svg));
            }
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.redeem_pairing", move |args| {
        let direct = text(&args);
        let uri = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("uri").map(text).unwrap_or_default().trim().to_string()
        };
        async move {
            if uri.is_empty() {
                return Err("Pairing URI is required".into());
            }
            let reply = call("RedeemPairing", json!({ "uri": uri })).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.add_route", move |args| {
        let device_id = args.field("device_id").map(text).unwrap_or_default();
        let addr = args.field("addr").map(text).unwrap_or_default();
        let port = args
            .field("port")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.0 && *n <= 65535.0)
            .map(|n| n as u16);
        async move {
            if device_id.is_empty() || addr.trim().is_empty() {
                return Err("Device ID and route address are required".into());
            }
            let mut params = json!({ "deviceId": device_id, "addr": addr.trim() });
            if let Some(port) = port {
                params["port"] = json!(port);
            }
            let reply = call("AddPeerRoute", params).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.remove_route", move |args| {
        let device_id = args.field("device_id").map(text).unwrap_or_default();
        let route_id = args.field("route_id").map(text).unwrap_or_default();
        async move {
            if device_id.is_empty() || route_id.is_empty() {
                return Err("Device ID and route ID are required".into());
            }
            let reply = call(
                "RemovePeerRoute",
                json!({ "deviceId": device_id, "routeId": route_id }),
            )
            .await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.remove", move |args| {
        let direct = text(&args);
        let device_id = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("device_id").map(text).unwrap_or_default()
        };
        async move {
            if device_id.is_empty() {
                return Err("Device ID is required".into());
            }
            let reply = call("RemovePeer", json!({ "deviceId": device_id })).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.retry", move |args| {
        let direct = text(&args);
        let device_id = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("device_id").map(text).unwrap_or_default()
        };
        async move {
            if device_id.is_empty() {
                return Err("Device ID is required".into());
            }
            let reply = call("RetryPeer", json!({ "deviceId": device_id })).await?;
            Ok(json_to_value(&reply))
        }
    });
}

async fn call(method: &str, params: Json) -> Result<Json, String> {
    engine::get().call(method, params).await
}

fn json_to_value(json: &Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}

fn render_qr_svg(data: &str) -> Option<String> {
    let code = qrcode::QrCode::new(data.as_bytes()).ok()?;
    let svg = code
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(160, 160)
        .quiet_zone(true)
        .dark_color(qrcode::render::svg::Color("#111111"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    Some(svg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_svg_encodes_pairing_uri() {
        let svg = render_qr_svg("zeronium://pair?v=1&d=dev-1&fp=aa11bb22&k=abc&s=xyz&r=192.168.1.10:27656")
            .expect("render QR SVG");
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"), "unexpected svg: {}", &svg[..svg.len().min(80)]);
        assert!(svg.contains("<path") || svg.contains("<rect"));
    }
}
