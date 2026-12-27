use std::{cell::RefCell, rc::Rc};

use serde_json::{Value as Json, json};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Shared, Value};

use crate::host_util::text;
use crate::engine::{self, rpc::Watch};

#[derive(Default)]
struct Peers {
    shared: RefCell<Vec<Shared>>,
    watches: RefCell<Vec<Watch>>,
    info: RefCell<Json>,
    list: RefCell<Json>,
    nearby: RefCell<Json>,
    incoming: RefCell<Json>,
    outgoing: RefCell<Json>,
    state: RefCell<&'static str>,
}

thread_local! {
    static PEERS: Rc<Peers> = Rc::new(Peers::new());
}

impl Peers {
    fn new() -> Self {
        Self {
            shared: RefCell::default(),
            watches: RefCell::default(),
            info: RefCell::new(Json::Null),
            list: RefCell::new(Json::Array(Vec::new())),
            nearby: RefCell::new(Json::Array(Vec::new())),
            incoming: RefCell::new(Json::Array(Vec::new())),
            outgoing: RefCell::new(Json::Null),
            state: RefCell::new("loading"),
        }
    }

    fn value(&self) -> Value {
        Value::record([
            ("state", Value::from(*self.state.borrow())),
            ("info", json_to_value(&self.info.borrow())),
            ("list", json_to_value(&self.list.borrow())),
            ("nearby", json_to_value(&self.nearby.borrow())),
            ("incoming", json_to_value(&self.incoming.borrow())),
            ("outgoing", json_to_value(&self.outgoing.borrow())),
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
            let mut watches = Vec::with_capacity(4);

            let heard = Rc::downgrade(&peers);
            watches.push(rpc.watch("WatchPeers", json!({}), move |item| {
                if let Some(peers) = heard.upgrade() {
                    *peers.list.borrow_mut() = item;
                    *peers.state.borrow_mut() = "ready";
                    peers.publish();
                }
            }));

            let heard_nearby = Rc::downgrade(&peers);
            watches.push(rpc.watch("WatchNearbyPeers", json!({}), move |item| {
                if let Some(peers) = heard_nearby.upgrade() {
                    *peers.nearby.borrow_mut() = item;
                    peers.publish();
                }
            }));

            let heard_incoming = Rc::downgrade(&peers);
            watches.push(rpc.watch("WatchIncomingPairings", json!({}), move |item| {
                if let Some(peers) = heard_incoming.upgrade() {
                    *peers.incoming.borrow_mut() = item;
                    peers.publish();
                }
            }));

            let heard_outgoing = Rc::downgrade(&peers);
            watches.push(rpc.watch("WatchOutgoingPairing", json!({}), move |item| {
                if let Some(peers) = heard_outgoing.upgrade() {
                    *peers.outgoing.borrow_mut() = item;
                    peers.publish();
                }
            }));

            *peers.watches.borrow_mut() = watches;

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
    if peers.watches.borrow().is_empty() {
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
        let access = args.field("access").map(text).filter(|s| !s.is_empty());
        async move {
            let mut params = serde_json::Map::new();
            if let Some(ttl) = ttl {
                params.insert("ttlSecs".into(), json!(ttl));
            }
            if let Some(label) = label {
                params.insert("label".into(), json!(label));
            }
            if let Some(access) = access {
                params.insert("access".into(), json!(access));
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
        let access = args.field("access").map(text).filter(|s| !s.is_empty());
        async move {
            if uri.is_empty() {
                return Err("Pairing URI is required".into());
            }
            let mut params = json!({ "uri": uri });
            if let Some(access) = access {
                params["access"] = json!(access);
            }
            let reply = call("RedeemPairing", params).await?;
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

    host.async_action("peers.rename", move |args| {
        let device_id = args.field("device_id").map(text).unwrap_or_default();
        let name = args
            .field("name")
            .map(text)
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        async move {
            if device_id.is_empty() {
                return Err("Device ID is required".into());
            }
            let reply = call("RenamePeer", json!({ "deviceId": device_id, "name": name })).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.set_access", move |args| {
        let device_id = args.field("device_id").map(text).unwrap_or_default();
        let access = args.field("access").map(text).unwrap_or_default();
        async move {
            if device_id.is_empty() || access.trim().is_empty() {
                return Err("Device ID and access mode are required".into());
            }
            let reply = call(
                "SetPeerAccess",
                json!({ "deviceId": device_id, "access": access.trim() }),
            )
            .await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.reset_routes", move |args| {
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
            let reply = call("ResetPeerRoutes", json!({ "deviceId": device_id })).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.scan_nearby", move |_| async move {
        let reply = call("ScanNearbyPeers", json!({})).await?;
        Ok(json_to_value(&reply))
    });

    host.async_action("peers.start_lan_pairing", move |args| {
        let direct = text(&args);
        let device_id = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("device_id").map(text).unwrap_or_default()
        };
        let access = args.field("access").map(text).filter(|s| !s.is_empty());
        async move {
            if device_id.is_empty() {
                return Err("Device ID is required".into());
            }
            let mut params = json!({ "deviceId": device_id });
            if let Some(access) = access {
                params["access"] = json!(access);
            }
            let reply = call("StartLanPairing", params).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.submit_lan_code", move |args| {
        let session_id = args.field("session_id").map(text).unwrap_or_default();
        let code = args.field("code").map(text).unwrap_or_default();
        let access = args.field("access").map(text).filter(|s| !s.is_empty());
        async move {
            if session_id.is_empty() || code.trim().is_empty() {
                return Err("Session ID and 6-digit code are required".into());
            }
            let mut params = json!({ "sessionId": session_id, "code": code.trim() });
            if let Some(access) = access {
                params["access"] = json!(access);
            }
            let reply = call("SubmitLanPairingCode", params).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.cancel_lan_pairing", move |args| {
        let direct = text(&args);
        let session_id = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("session_id").map(text).unwrap_or_default()
        };
        async move {
            if session_id.is_empty() {
                return Ok(Value::Nil);
            }
            let reply = call("CancelLanPairing", json!({ "sessionId": session_id })).await?;
            Ok(json_to_value(&reply))
        }
    });

    host.async_action("peers.decline_incoming_pairing", move |args| {
        let direct = text(&args);
        let session_id = if !direct.trim().is_empty() {
            direct.trim().to_string()
        } else {
            args.field("session_id").map(text).unwrap_or_default()
        };
        async move {
            if session_id.is_empty() {
                return Ok(Value::Nil);
            }
            let reply = call("DeclineIncomingPairing", json!({ "sessionId": session_id })).await?;
            Ok(json_to_value(&reply))
        }
    });
}

async fn call(method: &str, params: Json) -> Result<Json, String> {
    engine::get().call(method, params).await
}

fn json_to_value(json: &Json) -> Value {
    crate::host_util::json_to_value(json)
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
