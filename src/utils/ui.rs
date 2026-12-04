use console::style;
use indicatif::{ProgressBar, ProgressStyle};

// UI helper functions - planned for future CLI improvements
#[allow(dead_code)]
pub fn success(msg: &str) {
    println!("{} {}", style("✅").green().bold(), msg);
}

pub fn error(msg: &str) {
    eprintln!("{} {}", style("❌").red().bold(), msg);
}

#[allow(dead_code)]
pub fn warning(msg: &str) {
    println!("{} {}", style("⚠️").yellow().bold(), msg);
}

#[allow(dead_code)]
pub fn info(msg: &str) {
    println!("{} {}", style("ℹ").blue().bold(), msg);
}

#[allow(dead_code)]
pub fn create_progress_bar(len: u64) -> ProgressBar {
    let pb = ProgressBar::new(len);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{bar:40.cyan/blue}] {bytes}/{total_bytes} ({eta})")
            // NOTE: This expect() is acceptable because the template string is a compile-time constant.
            // If the template is invalid, it's a programmer error and should fail fast at startup.
            .expect("BUG: Invalid hardcoded progress bar template")
            .progress_chars("#>-"),
    );
    pb
}

#[allow(dead_code)]
pub fn create_spinner(msg: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.green} {msg}")
            // NOTE: This expect() is acceptable because the template string is a compile-time constant.
            // If the template is invalid, it's a programmer error and should fail fast at startup.
            .expect("BUG: Invalid hardcoded spinner template"),
    );
    pb.set_message(msg.to_string());
    pb
}

// ── What an install says while it runs ──────────────────────────────────────────────
//
// One line per step, `✓ label  detail`, so an install reads as what it did: resolved,
// checked, downloaded, verified, extracted, installed, linked. The download draws a bar
// in a terminal and a single line anywhere else (a script, a CI log), where a bar would
// be control characters. `--quiet` keeps errors and the final line; `--verbose` adds the
// URLs and paths behind each step.

use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    Quiet,
    Normal,
    Verbose,
}

static VERBOSITY: OnceLock<Verbosity> = OnceLock::new();

/// Set once, from the command line, before anything is printed.
pub fn set_verbosity(v: Verbosity) {
    let _ = VERBOSITY.set(v);
}

pub fn verbosity() -> Verbosity {
    *VERBOSITY.get().unwrap_or(&Verbosity::Normal)
}

/// `→ rite 0.2.11 (registry altagen)`: what is about to happen.
pub fn header(msg: &str) {
    if verbosity() != Verbosity::Quiet {
        println!("{} {}", style("→").cyan().bold(), msg);
    }
}

/// `✓ Checksum             sha256, SHA256SUMS.txt`: one step, done.
pub fn step(label: &str, detail: &str) {
    if verbosity() != Verbosity::Quiet {
        println!("{} {:<20} {}", style("✓").green().bold(), label, detail);
    }
}

/// A step that did not happen: `· Post-install         skipped`.
pub fn skipped(label: &str, detail: &str) {
    if verbosity() != Verbosity::Quiet {
        println!("{} {:<20} {}", style("·").dim(), label, detail);
    }
}

/// A step that failed without stopping the install. Shown even with `--quiet`.
pub fn failed(label: &str, detail: &str) {
    println!("{} {:<20} {}", style("✗").red().bold(), label, detail);
}

/// What lies behind a step — a URL, a path — shown with `--verbose` only.
pub fn detail(msg: &str) {
    if verbosity() == Verbosity::Verbose {
        println!("    {}", style(msg).dim());
    }
}

/// The download's bar: drawn on a terminal, hidden elsewhere (and with `--quiet`), where
/// the step line after it says the same in one line.
pub fn download_bar(name: &str) -> ProgressBar {
    use std::io::IsTerminal;
    if verbosity() == Verbosity::Quiet || !std::io::stderr().is_terminal() {
        return ProgressBar::hidden();
    }
    let pb = ProgressBar::new(0);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{prefix:.cyan.bold} {msg}\n  {bar:32.cyan/blue} {bytes}/{total_bytes} · {bytes_per_sec} · {eta}")
            .expect("BUG: Invalid hardcoded progress bar template")
            .progress_chars("█▉▊▋▌▍▎▏ "),
    );
    pb.set_prefix("↓");
    pb.set_message(name.to_string());
    pb
}

/// `22.1 MB`, `640 KB`, `512 B`.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// `3.4s`, `1m 12s`.
pub fn human_duration(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 60.0 {
        format!("{s:.1}s")
    } else {
        format!("{}m {:02}s", (s / 60.0) as u64, (s % 60.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations_read_the_way_people_say_them() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(23_173_120), "22 MB");
        assert_eq!(human_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(human_duration(Duration::from_millis(3400)), "3.4s");
        assert_eq!(human_duration(Duration::from_secs(72)), "1m 12s");
    }
}
