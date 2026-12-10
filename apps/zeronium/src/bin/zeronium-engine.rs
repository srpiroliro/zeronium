#![cfg_attr(windows, windows_subsystem = "windows")]

use zeronium_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--keychain-update-helper") {
        std::process::exit(zeronium_engine::agent_accounts::run_keychain_update_helper());
    }
    if let Some(result) = zeronium_mcp::cli::try_fast_path() {
        return result;
    }
    match std::env::args().nth(1).as_deref() {
        Some("--noop-browser") => Ok(()),
        Some("mcp-proxy") => zeronium_mcp::proxy::run(),
        Some("--version" | "-V") => {
            println!("zeronium-engine {}", zeronium_update::current_version());
            Ok(())
        }
        Some("--build-id") => {
            println!("{}", zeronium_engine::build_id());
            Ok(())
        }
        Some("--builtin-plugins-digest") => {
            println!("{}", zeronium_engine::builtin_plugins_digest());
            Ok(())
        }
        None => zeronium_app::background::run(),
        Some(_) => match zeronium_cli::run(zeronium_update::current_version(), Engines::InProcess) {
            Launch::Done(result) => result,
            Launch::Engine(command) => zeronium_app::run_engine_command(command),
            Launch::Window { .. } => {
                anyhow::bail!("zeronium-engine has no window: open the Zeronium app")
            }
            #[cfg(target_os = "linux")]
            Launch::Appshot => anyhow::bail!("zeronium-engine has no window: open the Zeronium app"),
        },
    }
}
