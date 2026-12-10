#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod crash;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod peer_cli;
pub mod plugin_cli;

pub use engine_commands::run_engine_command;
pub use zeronium_cli::{
    DEFAULT_EDGE_URL, DEFAULT_WORKOS_CLIENT_ID, edge_url_from_env, init_logging,
    long_running_setup, open_log_file, paths, workos_client_id_from_env,
};

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

pub fn engine_config_from_env() -> zeronium_engine::EngineConfig {
    #[cfg(target_os = "macos")]
    zeronium_engine::heap::set_trim(allocator::trim);
    let edge_token = std::env::var("ZERONIUM_EDGE_TOKEN").ok();
    zeronium_engine::EngineConfig {
        data_dir: paths::data_dir(),
        edge_url: edge_url_from_env(),
        ipc_port: zeronium_cli::ipc_port_from_env(),
        peer_port: zeronium_cli::peer_port_from_env(),
        default_harness: harness_from_env(),
        org_id: std::env::var("ZERONIUM_ORG_ID").ok(),
        workos_client_id: workos_client_id_from_env(&edge_token),
        edge_token,
    }
}

pub fn harness_from_env() -> zeronium_engine::HarnessId {
    match std::env::var("ZERONIUM_HARNESS").as_deref().map(str::trim) {
        Ok("mock") => zeronium_engine::HarnessId::Mock,
        Ok("codex") => zeronium_engine::HarnessId::Codex,
        Ok("cursor") => zeronium_engine::HarnessId::Cursor,
        Ok("devin") => zeronium_engine::HarnessId::Devin,
        Ok("grok") => zeronium_engine::HarnessId::Grok,
        Ok("hermes") => zeronium_engine::HarnessId::Hermes,
        Ok("pi") => zeronium_engine::HarnessId::Pi,
        Ok("antigravity") => zeronium_engine::HarnessId::Antigravity,
        Ok("muse") => zeronium_engine::HarnessId::Muse,
        _ => zeronium_engine::HarnessId::ClaudeCode,
    }
}

pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut config = zeronium_mcp::McpConfig::from_env();
    config.data_dir.get_or_insert_with(paths::data_dir);
    runtime.block_on(zeronium_mcp::run(config))
}
