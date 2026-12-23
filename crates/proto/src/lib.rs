pub mod agent;
pub mod agent_messages;
pub mod app_update;
pub mod attachment_mentions;
pub mod chat_context;
pub mod chat_mentions;
pub mod citations;
pub mod delegation;
pub mod change_request_assessment;
pub mod device_paths;
pub mod entities;
pub mod annotation;
pub mod file_mentions;
pub mod invocation;
pub mod mcp;
pub mod motion;
pub mod plan_usage;
pub mod preview;
pub mod program_status;
pub mod projectless;
pub mod projects;
pub mod redact;
pub mod providers;
pub mod run_errors;
pub mod sidebar_pins;
pub mod truchet;
pub mod view;
pub mod voice;
pub mod workspace;

pub use agent::*;
pub use app_update::{AppInstall, AppUpdateApplied, AppUpdatePhase, AppUpdateStatus};
pub use chat_context::*;
pub use citations::*;
pub use delegation::{
    CohortDisposition, CompletionWake, DelegatedInput, DelegatedStatus, DelegatedTask, DelegatedTaskView,
    DelegationBaseline, DelegationMode, DeliveryState, WakeItem, WakeKind, WakeNotice,
};
pub use entities::*;
pub use mcp::*;
pub use preview::*;
pub use program_status::*;
pub use sidebar_pins::*;
pub use truchet::{
    PROJECT_ARTWORK_MAX_BYTES, PROJECT_ARTWORK_PATHS, TRUCHET_GRID, TRUCHET_STROKE_RATIO,
    TruchetTile, default_hue_of, project_default_hue,
    project_seed, project_truchet_tile, truchet_tile,
};
pub use workspace::*;

pub fn version_triple(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim().splitn(3, '.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch = parts.next()?;
    let patch: u64 = patch
        .split(['-', '+'])
        .next()
        .unwrap_or(patch)
        .parse()
        .ok()?;
    Some((major, minor, patch))
}
