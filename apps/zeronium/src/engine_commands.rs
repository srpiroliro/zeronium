use zeronium_cli::EngineCommand;

use crate::{engine_config_from_env, ipc_cli, mcp_cli, peer_cli, plugin_cli, workspace_cli};

pub fn run_engine_command(command: EngineCommand) -> anyhow::Result<()> {
    match command {
        EngineCommand::Headless => {
            let config = engine_config_from_env();
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(async {
                let engine = zeronium_engine::Engine::new(config);
                engine.run().await
            })
        }
        EngineCommand::Pair { ttl_secs, label, one_way, json } => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(peer_cli::pair(
                ttl_secs,
                label,
                one_way,
                json,
                config.ipc_port,
                &config.data_dir,
            ))
        }
        EngineCommand::Peer(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(peer_cli::run(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Project(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(workspace_cli::run_project(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Profile(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(workspace_cli::run_profile(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Section(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(workspace_cli::run_section(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Status => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(ipc_cli::status(engine_config_from_env()))
        }
        EngineCommand::Sync => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(ipc_cli::sync_cli(config.ipc_port, &config.data_dir))
        }
        EngineCommand::Mcp => crate::run_mcp(),
        EngineCommand::McpPool(args) => zeronium_mcp::cli::run_mcp_command(&args),
        EngineCommand::Tool(args) => zeronium_mcp::cli::run_tool_command(&args),
        EngineCommand::McpServers(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(mcp_cli::run(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Plugin(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(plugin_cli::run(command, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Template(command) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(plugin_cli::run_template(
                command,
                config.ipc_port,
                &config.data_dir,
            ))
        }
        EngineCommand::Update { check, all } => {
            let runtime = tokio::runtime::Runtime::new()?;
            let config = engine_config_from_env();
            runtime.block_on(crate::update_cli::run(check, all, config.ipc_port, &config.data_dir))
        }
        EngineCommand::Engine => crate::background::run(),
    }
}
