use serde::{Deserialize, Serialize};

pub mod capabilities {
    pub const COMPOSER_REFERENCES_V1: &str = "composer-references-v1";
    pub const MESSAGE_QUEUE_V1: &str = "message-queue-v1";
    pub const MESSAGE_QUEUE_ACTIONS_V1: &str = "message-queue-actions-v1";
    pub const MESSAGE_QUEUE_ATTACHMENTS_V1: &str = "message-queue-attachments-v1";
    pub const MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1: &str =
        "message-queue-clean-attachment-text-v1";
    pub const MESSAGE_QUEUE_EDIT_LEASE_V1: &str = "message-queue-edit-lease-v1";
    pub const HARNESS_UPDATES_V1: &str = "harness-updates-v1";
    /// Answers `WatchAppUpdate` / `CheckAppUpdate` / `ApplyAppUpdate` (Zeronium's own releases).
    pub const APP_UPDATES_V1: &str = "app-updates-v1";
    pub const PROJECTLESS_SCRATCH_V1: &str = "projectless-scratch-v1";
    pub const SIDEBAR_SECTION_ORDER_V1: &str = "sidebar-section-order-v1";
    pub const DESKTOP_NOTIFICATIONS_V1: &str = "desktop-notifications-v1";
    pub const PROVIDER_SWITCH_V1: &str = "provider-switch-v1";
    pub const BACKGROUND_TASKS_V1: &str = "background-tasks-v1";
    pub const ZGX_INTERFACE_V1: &str = "zgx-interface-v1";

    pub const ASYNC_DELEGATION_V1: &str = "async-delegation-v1";
    pub const DIRECT_PEER_V1: &str = "direct-peer-v1";
    /// Peer links negotiate one heartbeat (`Hello.heartbeat_ms`): the slower side pings,
    /// the faster side only answers, and silence limits scale with the agreed interval.
    pub const PEER_HEARTBEAT_V1: &str = "peer-heartbeat-v1";
    /// Advertised only by thin mobile clients (the iOS app): they always dial out, never
    /// accept inbound links, and must not be dialed, probed or pinged by desktops.
    pub const PEER_MOBILE_V1: &str = "peer-mobile-v1";
    /// Peer accepts raw-deflate compressed doc delta frames (`0x03`) on `StreamKind::Doc`.
    pub const PEER_DOC_DEFLATE_V1: &str = "peer-doc-deflate-v1";

    pub const CURRENT: &[&str] = &[
        COMPOSER_REFERENCES_V1,
        MESSAGE_QUEUE_V1,
        MESSAGE_QUEUE_ACTIONS_V1,
        MESSAGE_QUEUE_ATTACHMENTS_V1,
        MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1,
        MESSAGE_QUEUE_EDIT_LEASE_V1,
        HARNESS_UPDATES_V1,
        APP_UPDATES_V1,
        PROJECTLESS_SCRATCH_V1,
        SIDEBAR_SECTION_ORDER_V1,
        PROVIDER_SWITCH_V1,
        BACKGROUND_TASKS_V1,
        ZGX_INTERFACE_V1,
        ASYNC_DELEGATION_V1,
        DIRECT_PEER_V1,
        PEER_HEARTBEAT_V1,
        PEER_DOC_DEFLATE_V1,
        crate::voice::remote::CAPABILITY,
    ];

    pub fn current() -> Vec<String> {
        CURRENT.iter().map(|value| (*value).to_string()).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceScope {
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub device_id: String,
    pub workspace_scope: WorkspaceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_sdk_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl EngineInfo {
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|value| value == capability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_scope_uses_wire_safe_names() {
        assert_eq!(serde_json::to_string(&WorkspaceScope::Local).unwrap(), "\"local\"");
        assert_eq!(
            serde_json::from_str::<WorkspaceScope>("\"local\"").unwrap(),
            WorkspaceScope::Local
        );
    }

    #[test]
    fn engine_info_uses_camel_case_fields() {
        let info = EngineInfo {
            device_id: "device-1".into(),
            workspace_scope: WorkspaceScope::Local,
            cursor_sdk_version: Some("1.0.31".into()),
            capabilities: capabilities::current(),
            build: None,
        };
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            serde_json::json!({
                "deviceId": "device-1",
                "workspaceScope": "local",
                "cursorSdkVersion": "1.0.31",
                "capabilities": [
                    "composer-references-v1",
                    "message-queue-v1",
                    "message-queue-actions-v1",
                    "message-queue-attachments-v1",
                    "message-queue-clean-attachment-text-v1",
                    "message-queue-edit-lease-v1",
                    "harness-updates-v1",
                    "app-updates-v1",
                    "projectless-scratch-v1",
                    "sidebar-section-order-v1",
                    "provider-switch-v1",
                    "background-tasks-v1",
                    "zgx-interface-v1",
                    "async-delegation-v1",
                    "direct-peer-v1",
                    "peer-heartbeat-v1",
                    "peer-doc-deflate-v1",
                    "voice-client-media-v1"
                ],
            })
        );
    }

    #[test]
    fn old_engine_info_defaults_to_no_capabilities() {
        let info: EngineInfo = serde_json::from_value(serde_json::json!({
            "deviceId": "old",
            "workspaceScope": "local"
        }))
        .unwrap();
        assert!(info.capabilities.is_empty());
        assert!(info.cursor_sdk_version.is_none());
        assert!(!info.supports(capabilities::MESSAGE_QUEUE_V1));
        assert!(!info.supports(capabilities::COMPOSER_REFERENCES_V1));
    }
}
