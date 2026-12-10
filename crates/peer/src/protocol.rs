use serde::{Deserialize, Serialize};
use zeronium_proto::PreviewService;

use crate::routes::PeerRoute;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CtrlMessage {
    Hello {
        device_id: String,
        name: String,
        platform: String,
        version: String,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default)]
        routes: Vec<PeerRoute>,
    },
    RoutesUpdate {
        routes: Vec<PeerRoute>,
    },
    Ping {
        nonce: u64,
        sent_ms: i64,
    },
    Pong {
        nonce: u64,
        sent_ms: i64,
    },
    PreviewCatalog {
        services: Vec<PreviewService>,
    },
    WakeDoc {
        chat_id: String,
    },
    Migrate {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    pub secret: String,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
}
