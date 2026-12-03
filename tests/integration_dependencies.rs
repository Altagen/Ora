//! System dependencies, through the real binary and offline: a package whose dependency is
//! missing is not installed, nothing is downloaded for it, and `--skip-deps` goes past.

mod helpers;
use assert_cmd::prelude::*;
use helpers::TestEnvironment;
use predicates::prelude::*;
use std::process::Command;

/// A package that needs a library no system has, from a URL nothing answers on: if Ora got
/// as far as downloading, the error would say so instead.
const REPO: &str = r#"
name = "needs-a-lib"
description = "A package with a system dependency"
repo_version = 1

[source]
type = "direct-url"

[source.download.urls]
linux_x86_64 = "http://127.0.0.1:9/needs-a-lib-{version}.tar.gz"
linux_aarch64 = "http://127.0.0.1:9/needs-a-lib-{version}.tar.gz"
macos_x86_64 = "http://127.0.0.1:9/needs-a-lib-{version}.tar.gz"
macos_aarch64 = "http://127.0.0.1:9/needs-a-lib-{version}.tar.gz"

[install]
binaries = ["needs-a-lib"]

[security]
allow_insecure = true

[[metadata.dependencies]]
name = "Ora's test library"
library = "libora-test-never-installed.so.0"
packages = { arch = "ora-test-lib", debian = "libora-test-lib0", fedora = "ora-test-lib", suse = "libora-test-lib0" }
"#;

fn ora(env: &TestEnvironment) -> Command {
    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("ora"));
    cmd.env("ORA_CONFIG_DIR", env.config_dir())
        .env("ORA_CACHE_DIR", env.cache_dir())
        .env("ORA_DATA_DIR", env.data_dir());
    cmd
}

#[test]
fn a_missing_dependency_stops_the_install_before_any_download() {
    let env = TestEnvironment::new().unwrap();
    let repo = env.base_dir().join("needs-a-lib.repo");
    std::fs::write(&repo, REPO).unwrap();

    ora(&env)
        .args(["install", "--repo"])
        .arg(&repo)
        .args(["needs-a-lib", "--version", "1.0.0", "--allow-insecure"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("needs, on this system"))
        .stdout(predicate::str::contains(
            "Ora's test library (libora-test-never-installed.so.0)",
        ))
        .stderr(predicate::str::contains(
            "its system dependencies are missing",
        ))
        .stderr(predicate::str::contains("127.0.0.1:9").not());
    assert!(!env.is_package_installed("needs-a-lib"));

    // Past the check with --skip-deps: what fails now is the download, which proves the
    // check let it through rather than stopping it again.
    ora(&env)
        .args(["install", "--repo"])
        .arg(&repo)
        .args([
            "needs-a-lib",
            "--version",
            "1.0.0",
            "--allow-insecure",
            "--skip-deps",
        ])
        .assert()
        .failure()
        .stdout(predicate::str::contains("Installing it anyway"))
        .stderr(predicate::str::contains("its system dependencies are missing").not());
    env.cleanup();
}

#[test]
fn validate_refuses_a_dependency_it_could_not_check_or_install() {
    let env = TestEnvironment::new().unwrap();
    let check = |body: &str| {
        let repo = env.base_dir().join("v.repo");
        std::fs::write(&repo, REPO.replace(
            "library = \"libora-test-never-installed.so.0\"\npackages = { arch = \"ora-test-lib\", debian = \"libora-test-lib0\", fedora = \"ora-test-lib\", suse = \"libora-test-lib0\" }",
            body,
        ))
        .unwrap();
        ora(&env).arg("validate").arg(&repo).assert()
    };
    check("library = \"libx.so.0\"\npackages = { arch = \"x\" }").success();
    check("packages = { arch = \"x\" }")
        .failure()
        .stderr(predicate::str::contains("neither a library nor a command"));
    check("library = \"libx.so.0\"\npackages = { gentoo = \"x\" }")
        .failure()
        .stderr(predicate::str::contains("'gentoo' is not a family"));
    env.cleanup();
}
