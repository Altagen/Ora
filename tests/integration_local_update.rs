//! Install and update end to end, with nothing leaving this machine.
//!
//! A git registry on disk (`file://`) holds one `.repo`; a mock HTTP server on 127.0.0.1
//! publishes its version list, its archives and a `checksums.txt`. Every step a real
//! `ora install` / `ora update` takes runs against them: registry sync, version
//! discovery, download, checksum, extraction, deployment, the binary link.
//!
//! What it holds, because each one was broken or missing before 0.2.8:
//!   * update installs the new version before removing the old one, so a failed
//!     download or checksum leaves the installed version working;
//!   * update on the latest version changes nothing;
//!   * a checksum that does not match, or a file the checksums do not list, is refused;
//!   * the binary keeps its execute bit through a tar.

mod helpers;

use assert_cmd::Command;
use helpers::TestEnvironment;
use predicates::prelude::*;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// A tar.gz holding one executable `tool` that prints `version`.
fn tool_archive(version: &str) -> Vec<u8> {
    let script = format!("#!/bin/sh\necho {version}\n");
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "tool", script.as_bytes())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A git repository with `ora-registry/tool.repo`, as a registry URL.
fn local_registry(dir: &Path, server_url: &str) -> String {
    let repo = git2::Repository::init(dir).unwrap();
    std::fs::create_dir_all(dir.join("ora-registry")).unwrap();
    let definition = r#"
name = "tool"
description = "A package served from 127.0.0.1 for the local update test"
repo_version = 1

[source]
type = "custom-api"
api_url = "SERVER"

[source.version]
discovery_url = "SERVER/versions"
discovery_type = "text"
regex = "v(\\d+\\.\\d+\\.\\d+)"

[source.download]
url = "SERVER/dl/{version}/tool-{version}.tar.gz"

[install]
binaries = ["tool"]

[security.checksum]
url = "SERVER/dl/{version}/SHA256SUMS.txt"
algorithm = "sha256"
format = "multi-hash"
"#
    .replace("SERVER", server_url);
    std::fs::write(dir.join("ora-registry/tool.repo"), definition).unwrap();

    let mut index = repo.index().unwrap();
    index
        .add_all(
            ["ora-registry/*"].iter(),
            git2::IndexAddOption::DEFAULT,
            None,
        )
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let sig = git2::Signature::now("Ora Test", "test@example.com").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "tool", &tree, &[])
        .unwrap();
    format!("file://{}", dir.display())
}

/// The mock server's routes for one published version.
struct Release {
    _archive: mockito::Mock,
    _checksums: mockito::Mock,
}

/// Publish `version`. `checksum` decides what `checksums.txt` says about it.
fn publish(server: &mut mockito::Server, version: &str, checksum: Checksum) -> Release {
    let archive = tool_archive(version);
    let file = format!("tool-{version}.tar.gz");
    let listing = match checksum {
        Checksum::Right => format!("{}  {file}\n", sha256_hex(&archive)),
        Checksum::Wrong => format!("{}  {file}\n", sha256_hex(b"something else")),
        Checksum::Unlisted => format!("{}  other-{file}\n", sha256_hex(&archive)),
    };
    Release {
        _archive: server
            .mock("GET", format!("/dl/{version}/{file}").as_str())
            .with_body(archive)
            .create(),
        _checksums: server
            .mock("GET", format!("/dl/{version}/SHA256SUMS.txt").as_str())
            .with_body(listing)
            .create(),
    }
}

enum Checksum {
    Right,
    Wrong,
    Unlisted,
}

struct Local {
    env: TestEnvironment,
    home: tempfile::TempDir,
}

impl Local {
    fn new() -> Self {
        let env = TestEnvironment::new().unwrap();
        // The test environment's policy, with the server's address trusted — the way a
        // private Nexus or artifact server is: loopback as such stays blocked.
        std::fs::write(
            env.config_dir().join("security.toml"),
            r#"
[network]
trusted_hosts = ["127.0.0.1"]

[network.git]
https_only = false
allowed_schemes = ["https", "http", "file"]
"#,
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".local/bin")).unwrap();
        Self { env, home }
    }

    fn ora(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("ora"));
        cmd.env("ORA_CONFIG_DIR", self.env.config_dir())
            .env("ORA_CACHE_DIR", self.env.cache_dir())
            .env("ORA_DATA_DIR", self.env.data_dir())
            // The binary link goes to $HOME/.local/bin, which has no variable of its own.
            .env("HOME", self.home.path())
            .args(args);
        cmd
    }

    fn link(&self) -> PathBuf {
        self.home.path().join(".local/bin/tool")
    }

    /// What the installed `tool` prints, read through its link.
    fn installed_version(&self) -> String {
        let script = std::fs::read_to_string(self.link()).expect("tool is installed");
        script
            .lines()
            .last()
            .unwrap()
            .trim_start_matches("echo ")
            .to_string()
    }
}

#[test]
fn install_then_update_through_a_local_registry() {
    let mut server = mockito::Server::new();
    let registry_dir = tempfile::tempdir().unwrap();
    let registry_url = local_registry(registry_dir.path(), &server.url());
    let local = Local::new();

    local
        .ora(&["registry", "add", "local", &registry_url])
        .assert()
        .success();
    local.ora(&["registry", "sync"]).assert().success();

    // 1.0.0 is all there is.
    let versions = server
        .mock("GET", "/versions")
        .with_body("v1.0.0\n")
        .create();
    let _v1 = publish(&mut server, "1.0.0", Checksum::Right);
    local.ora(&["install", "tool"]).assert().success();
    assert!(local.link().is_symlink());
    assert_eq!(local.installed_version(), "1.0.0");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(local.link())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755, "the execute bit survives the tar");
    }
    let v1_dir = std::fs::canonicalize(local.link())
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    // Already the latest: nothing is downloaded again, nothing moves.
    local
        .ora(&["update", "tool"])
        .assert()
        .success()
        .stdout(predicate::str::contains("up to date"));
    assert_eq!(local.installed_version(), "1.0.0");

    // 1.1.0 is published: the update moves the link and removes 1.0.0.
    versions.remove();
    let versions = server
        .mock("GET", "/versions")
        .with_body("v1.0.0\nv1.1.0\n")
        .create();
    let _v11 = publish(&mut server, "1.1.0", Checksum::Right);
    local
        .ora(&["update", "tool"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1.0.0 → 1.1.0"));
    assert_eq!(local.installed_version(), "1.1.0");
    assert!(!v1_dir.exists(), "the old version's directory is removed");
    local
        .ora(&["list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1.1.0"));

    // 1.2.0 with a checksum that does not match: refused, and 1.1.0 still works.
    versions.remove();
    let versions = server
        .mock("GET", "/versions")
        .with_body("v1.1.0\nv1.2.0\n")
        .create();
    let _v12 = publish(&mut server, "1.2.0", Checksum::Wrong);
    local.ora(&["update", "tool"]).assert().failure();
    assert_eq!(local.installed_version(), "1.1.0");

    // 1.3.0 that the checksums file does not list: refused the same way.
    versions.remove();
    let _versions = server
        .mock("GET", "/versions")
        .with_body("v1.1.0\nv1.3.0\n")
        .create();
    let _v13 = publish(&mut server, "1.3.0", Checksum::Unlisted);
    local.ora(&["update", "tool"]).assert().failure();
    assert_eq!(local.installed_version(), "1.1.0");
    local
        .ora(&["list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1.1.0"));
}

#[test]
fn loopback_stays_refused_under_the_default_policy() {
    // The same package, with no trusted_hosts entry: the download is refused.
    let mut server = mockito::Server::new();
    let registry_dir = tempfile::tempdir().unwrap();
    let registry_url = local_registry(registry_dir.path(), &server.url());
    let local = Local::new();
    std::fs::write(
        local.env.config_dir().join("security.toml"),
        "[network.git]\nhttps_only = false\nallowed_schemes = [\"https\", \"http\", \"file\"]\n",
    )
    .unwrap();

    local
        .ora(&["registry", "add", "local", &registry_url])
        .assert()
        .success();
    local.ora(&["registry", "sync"]).assert().success();
    let _versions = server
        .mock("GET", "/versions")
        .with_body("v1.0.0\n")
        .create();
    let _v1 = publish(&mut server, "1.0.0", Checksum::Right);

    local.ora(&["install", "tool"]).assert().failure();
    assert!(!local.link().exists());
}

/// What an install says while it runs, outside a terminal (a script, a CI log): one line
/// per step and no bar — a bar there is control characters. `--quiet` keeps the final
/// line; `--verbose` adds what lies behind the steps.
#[test]
fn an_install_says_each_step_and_quiet_and_verbose_say_less_and_more() {
    let mut server = mockito::Server::new();
    let registry_dir = tempfile::tempdir().unwrap();
    let registry_url = local_registry(registry_dir.path(), &server.url());
    let _versions = server
        .mock("GET", "/versions")
        .with_body("v1.0.0\n")
        .create();
    let _v1 = publish(&mut server, "1.0.0", Checksum::Right);

    let fresh = || {
        let local = Local::new();
        local
            .ora(&["registry", "add", "local", &registry_url])
            .assert()
            .success();
        local.ora(&["registry", "sync"]).assert().success();
        local
    };
    let stdout = |local: &Local, args: &[&str]| {
        let out = local
            .ora(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(out).unwrap()
    };

    let normal = stdout(&fresh(), &["install", "tool"]);
    for line in [
        "→ tool 1.0.0 (registry local)",
        "✓ Downloaded           tool-1.0.0.tar.gz · ",
        "✓ Checksum             sha256 verified · SHA256SUMS.txt",
        "✓ Extracted            1 file",
        "✓ Installed            ",
        "✓ Linked               ~/.local/bin/tool",
        "✅ Successfully installed tool 1.0.0 in ",
    ] {
        assert!(normal.contains(line), "missing {line:?} in:\n{normal}");
    }
    assert!(
        !normal.contains('\u{1b}'),
        "no control characters outside a terminal:\n{normal}"
    );
    let order: Vec<usize> = [
        "→ tool",
        "Downloaded",
        "Checksum",
        "Extracted",
        "Installed",
        "Linked",
        "✅",
    ]
    .iter()
    .map(|s| normal.find(s).unwrap())
    .collect();
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "steps out of order:\n{normal}"
    );

    let quiet = stdout(&fresh(), &["--quiet", "install", "tool"]);
    assert_eq!(
        quiet.lines().filter(|l| !l.trim().is_empty()).count(),
        1,
        "only the final line:\n{quiet}"
    );
    assert!(quiet.contains("✅ Successfully installed tool 1.0.0"));

    let verbose = stdout(&fresh(), &["--verbose", "install", "tool"]);
    assert!(
        verbose.contains(&format!("{}/dl/1.0.0/tool-1.0.0.tar.gz", server.url())),
        "the download URL behind the step:\n{verbose}"
    );
    assert!(
        verbose.contains("tool_extract"),
        "the extraction directory:\n{verbose}"
    );
}
