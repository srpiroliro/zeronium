pub async fn update(_edge_url: &str, _check_only: bool) -> anyhow::Result<()> {
    println!(
        "zeronium {}: automatic updates are disabled. Update by pulling/building zeronium directly.",
        zeronium_update::app_version()
    );
    Ok(())
}
