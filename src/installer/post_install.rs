use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command as TokioCommand;
use tokio::time::timeout;

pub async fn run_post_install(
    script: &str,
    install_dir: &Path,
    version: &str,
    custom_env: &HashMap<String, String>,
    allow_without_confirmation: bool,
) -> Result<()> {
    // What will run, exactly, and with whose rights — asked before, never after.
    println!(
        "{} Post-install script, run with your permissions:",
        console::style("→").cyan().bold()
    );
    for line in script.lines() {
        println!("    {}", console::style(line).bold());
    }

    if !allow_without_confirmation {
        print!("  Run it? [y/N] ");
        use std::io::Write;
        std::io::stdout().flush().ok();

        let mut input = String::new();
        std::io::stdin()
            .read_line(&mut input)
            .context("Failed to read user input")?;

        let confirmed =
            input.trim().eq_ignore_ascii_case("y") || input.trim().eq_ignore_ascii_case("yes");

        if !confirmed {
            log::info!("Post-install script execution cancelled by user");
            crate::utils::ui::skipped("Post-install", "skipped: the package may need it to work");
            return Ok(());
        }
    } else {
        println!("  Running it without asking (--allow-insecure).");
    }

    log::info!("Running post-install script with user approval");

    // Prepare environment
    let mut env_vars = HashMap::new();
    env_vars.insert(
        "INSTALL_DIR".to_string(),
        install_dir.to_string_lossy().to_string(),
    );
    env_vars.insert("VERSION".to_string(), version.to_string());

    // Add custom env vars
    for (key, value) in custom_env {
        let resolved_value = resolve_env_value(value, install_dir, version);
        env_vars.insert(key.clone(), resolved_value);
    }

    // Load security configuration to get timeout setting
    let security_config = crate::config::SecurityConfig::load().unwrap_or_default();
    let timeout_duration = Duration::from_secs(security_config.scripts.timeout_seconds);

    log::info!(
        "Executing post-install script with timeout of {} seconds",
        security_config.scripts.timeout_seconds
    );

    // Execute command with timeout enforcement
    let mut cmd = TokioCommand::new("sh");
    cmd.arg("-c")
        .arg(script)
        .current_dir(install_dir)
        .envs(&env_vars)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output_future = cmd.output();

    let output = match timeout(timeout_duration, output_future).await {
        Ok(result) => result.context("Failed to execute post-install script")?,
        Err(_) => {
            log::error!(
                "❌ Post-install script exceeded timeout of {} seconds",
                security_config.scripts.timeout_seconds
            );
            anyhow::bail!(
                "Post-install script timed out after {} seconds. \
                 \n\nThis timeout is configured in security.toml: \
                 \n  [scripts] \
                 \n  timeout_seconds = {} \
                 \n\nTo increase the timeout, edit ~/.config/ora/security.toml",
                security_config.scripts.timeout_seconds,
                security_config.scripts.timeout_seconds
            );
        }
    };

    // What it said, and how it ended: a failure does not undo the install, but it is
    // shown — a line in a log nobody reads is how "exited with code 127" went unexplained.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        crate::utils::ui::step("Post-install", "done");
        for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
            crate::utils::ui::detail(line);
        }
    } else {
        let code = output
            .status
            .code()
            .map_or("by a signal".to_string(), |c| format!("{c}"));
        crate::utils::ui::failed("Post-install", &format!("exited {code}"));
        for line in stderr.lines().filter(|l| !l.trim().is_empty()).take(5) {
            println!("    {line}");
        }
    }

    Ok(())
}

fn resolve_env_value(value: &str, install_dir: &Path, version: &str) -> String {
    value
        .replace("{install_dir}", &install_dir.to_string_lossy())
        .replace("{version}", version)
}
