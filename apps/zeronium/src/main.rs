use zeronium_cli::{Engines, Launch};

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("--keychain-update-helper") {
        std::process::exit(zeronium_engine::agent_accounts::run_keychain_update_helper());
    }
    if std::env::args().nth(1).as_deref() == Some("--builtin-plugins-digest") {
        println!("{}", zeronium_engine::builtin_plugins_digest());
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("mcp-proxy") {
        return zeronium_mcp::proxy::run();
    }
    if let Some(result) = zeronium_mcp::cli::try_fast_path() {
        return result;
    }
    match zeronium_cli::run(zeronium_update::current_version(), Engines::InProcess) {
        Launch::Done(result) => result,
        Launch::Engine(command) => zeronium_app::run_engine_command(command),
        #[cfg(target_os = "linux")]
        Launch::Appshot => anyhow::bail!("Appshots are the desktop app's: open Zeronium and use its shortcut"),
        Launch::Window { .. } => anyhow::bail!(
            "this `zeronium` has no window: open the Zeronium app, or run `zeronium headless` for the engine alone"
        ),
    }
}
