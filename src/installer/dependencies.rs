//! System dependencies a package needs and Ora does not ship.
//!
//! A `.repo` declares them (`[[metadata.dependencies]]`): a shared library or a command, and
//! the package that provides it in each family of distributions. Before anything is
//! downloaded, Ora looks for each one. What is missing is named with the exact command
//! that installs it on this system, and that command runs only when the person agrees —
//! asked in a terminal, or `--install-deps` — in their own terminal, so `sudo` can ask for
//! a password. A registry never runs it on its own: a `.repo` is read from someone else's
//! git repository, and installing system packages is root's business.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::config::repo::SystemDependency;

/// How the families of distributions are installed into. The key is what a `.repo` writes
/// under `packages`. Each says yes for itself: the person has already agreed to this exact
/// command, and a second question, outside a terminal, would only abort it.
const MANAGERS: &[(&str, &[&str])] = &[
    ("arch", &["pacman", "-S", "--needed", "--noconfirm"]),
    ("debian", &["apt-get", "install", "-y"]),
    ("fedora", &["dnf", "install", "-y"]),
    ("suse", &["zypper", "--non-interactive", "install"]),
];

/// Distributions known by their own `ID` that do not say which family they belong to in
/// `ID_LIKE`, or say it in a way the table above does not use.
const ALIASES: &[(&str, &str)] = &[
    ("cachyos", "arch"),
    ("manjaro", "arch"),
    ("endeavouros", "arch"),
    ("garuda", "arch"),
    ("ubuntu", "debian"),
    ("linuxmint", "debian"),
    ("pop", "debian"),
    ("raspbian", "debian"),
    ("rhel", "fedora"),
    ("centos", "fedora"),
    ("rocky", "fedora"),
    ("almalinux", "fedora"),
    ("nobara", "fedora"),
    ("opensuse", "suse"),
    ("opensuse-tumbleweed", "suse"),
    ("opensuse-leap", "suse"),
    ("sles", "suse"),
];

/// The families a `.repo` may name under `packages`.
pub fn families() -> impl Iterator<Item = &'static str> {
    MANAGERS.iter().map(|(f, _)| *f)
}

/// What to do about a missing dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Name it, and ask before installing it when there is a terminal to ask in.
    Ask,
    /// Install it without asking (`--install-deps`).
    Install,
    /// Go on without it (`--skip-deps`).
    Skip,
}

/// The system as the checks see it. Detected for real, made by hand in the tests.
pub struct Host {
    pub os: String,
    /// The contents of `/etc/os-release`, when there is one.
    pub os_release: Option<String>,
    /// Where shared libraries are looked for.
    pub lib_dirs: Vec<PathBuf>,
    /// Where commands are looked for.
    pub path: Vec<PathBuf>,
    pub is_root: bool,
}

impl Host {
    pub fn detect() -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            os_release: std::fs::read_to_string("/etc/os-release")
                .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
                .ok(),
            lib_dirs: library_dirs(),
            path: std::env::var_os("PATH")
                .map(|p| std::env::split_paths(&p).collect())
                .unwrap_or_default(),
            is_root: is_root(),
        }
    }

    /// The family of distributions this one belongs to: its `ID`, then each `ID_LIKE`,
    /// the first one Ora knows how to install into.
    pub fn family(&self) -> Option<&'static str> {
        let release = self.os_release.as_deref()?;
        let field = |key: &str| {
            release.lines().find_map(|l| {
                l.strip_prefix(key)
                    .and_then(|v| v.strip_prefix('='))
                    .map(|v| v.trim().trim_matches('"').to_lowercase())
            })
        };
        let mut candidates: Vec<String> = field("ID").into_iter().collect();
        if let Some(like) = field("ID_LIKE") {
            candidates.extend(like.split_whitespace().map(str::to_string));
        }
        candidates.iter().find_map(|c| {
            let name = ALIASES
                .iter()
                .find(|(id, _)| id == c)
                .map(|(_, f)| *f)
                .unwrap_or(c.as_str());
            families().find(|f| *f == name)
        })
    }

    /// The distribution's own name, for a message about one Ora does not know.
    pub fn distribution(&self) -> String {
        let release = self.os_release.as_deref().unwrap_or("");
        ["PRETTY_NAME=", "NAME=", "ID="]
            .iter()
            .find_map(|key| release.lines().find_map(|l| l.strip_prefix(key)))
            .map(|v| v.trim().trim_matches('"').to_string())
            .unwrap_or_else(|| self.os.clone())
    }

    fn has(&self, dep: &SystemDependency) -> bool {
        let lib = dep
            .library
            .as_deref()
            .is_none_or(|l| self.lib_dirs.iter().any(|d| d.join(l).exists()));
        let cmd = dep
            .command
            .as_deref()
            .is_none_or(|c| self.path.iter().any(|d| is_executable(&d.join(c))));
        lib && cmd
    }
}

/// The dependencies that apply here and are not met.
pub fn missing<'a>(deps: &'a [SystemDependency], host: &Host) -> Vec<&'a SystemDependency> {
    deps.iter()
        .filter(|d| d.os.is_empty() || d.os.iter().any(|o| o == &host.os))
        .filter(|d| !host.has(d))
        .collect()
}

/// The command that installs `missing` here, or why there is none.
pub fn install_command(
    missing: &[&SystemDependency],
    host: &Host,
) -> std::result::Result<Vec<String>, String> {
    let family = host.family().ok_or_else(|| {
        format!(
            "Ora does not know how to install packages on {}",
            host.distribution()
        )
    })?;
    let mut packages: Vec<String> = Vec::new();
    for dep in missing {
        let Some(pkg) = dep.packages.get(family) else {
            return Err(format!(
                "this package names no {family} package for {}",
                dep.name
            ));
        };
        for p in pkg.split_whitespace() {
            if !packages.iter().any(|q| q == p) {
                packages.push(p.to_string());
            }
        }
    }
    let manager = MANAGERS
        .iter()
        .find(|(f, _)| *f == family)
        .map(|(_, m)| *m)
        .expect("a family found is a family with a manager");
    let mut cmd: Vec<String> = Vec::new();
    if !host.is_root {
        cmd.push("sudo".to_string());
    }
    cmd.extend(manager.iter().map(|s| s.to_string()));
    cmd.extend(packages);
    Ok(cmd)
}

/// Check `package`'s dependencies before it is fetched, and install the missing ones when
/// the person agrees. An error means: do not install.
pub fn ensure(package: &str, deps: &[SystemDependency], policy: Policy) -> Result<()> {
    let host = Host::detect();
    let gone = missing(deps, &host);
    if gone.is_empty() {
        let here: Vec<_> = deps
            .iter()
            .filter(|d| d.os.is_empty() || d.os.iter().any(|o| o == &host.os))
            .map(|d| d.name.as_str())
            .collect();
        if !here.is_empty() {
            crate::utils::ui::step("System dependencies", &here.join(", "));
        }
        return Ok(());
    }
    println!("\n{package} needs, on this system:");
    for dep in &gone {
        println!("  • {}", describe(dep));
    }
    if policy == Policy::Skip {
        println!(
            "Installing it anyway (--skip-deps): it may not start until these are installed.\n"
        );
        return Ok(());
    }

    let command = match install_command(&gone, &host) {
        Ok(c) => c,
        Err(why) => {
            println!("Install them with your system's package manager — {why}.");
            bail!(not_installed(package));
        }
    };
    println!("Install them with:\n  {}", command.join(" "));

    let go = match policy {
        Policy::Install => true,
        Policy::Ask if std::io::stdin().is_terminal() => confirm("Run it now? [y/N] ")?,
        _ => false,
    };
    if !go {
        bail!(not_installed(package));
    }

    let status = std::process::Command::new(&command[0])
        .args(&command[1..])
        .status()
        .with_context(|| format!("could not run {}", command[0]))?;
    if !status.success() {
        bail!(
            "{} failed ({status}); {package} was not installed",
            command.join(" ")
        );
    }
    let still = missing(deps, &Host::detect());
    if !still.is_empty() {
        let names: Vec<_> = still.iter().map(|d| d.name.as_str()).collect();
        bail!(
            "still missing after {}: {}; {package} was not installed",
            command[..command.len().min(3)].join(" "),
            names.join(", ")
        );
    }
    println!();
    Ok(())
}

fn describe(dep: &SystemDependency) -> String {
    match (dep.library.as_deref(), dep.command.as_deref()) {
        (Some(l), _) => format!("{} ({l})", dep.name),
        (None, Some(c)) => format!("{} (the `{c}` command)", dep.name),
        (None, None) => dep.name.clone(),
    }
}

fn not_installed(package: &str) -> String {
    format!(
        "{package} was not installed: its system dependencies are missing. Install them and \
         try again, pass --install-deps to let Ora run the command, or --skip-deps to install \
         it anyway"
    )
}

fn confirm(question: &str) -> Result<bool> {
    print!("{question}");
    std::io::stdout().flush().ok();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    let a = answer.trim();
    Ok(a.eq_ignore_ascii_case("y") || a.eq_ignore_ascii_case("yes"))
}

/// The directories the dynamic loader searches: `/etc/ld.so.conf` and what it includes,
/// `LD_LIBRARY_PATH`, and the usual places. Read rather than asked of `ldconfig`, which a
/// minimal system may not have on `PATH`.
fn library_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("LD_LIBRARY_PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    read_ld_conf(Path::new("/etc/ld.so.conf"), &mut dirs, 0);
    for d in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/lib/x86_64-linux-gnu",
        "/usr/lib/x86_64-linux-gnu",
        "/lib/aarch64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
    ] {
        dirs.push(PathBuf::from(d));
    }
    let mut seen = HashMap::new();
    dirs.retain(|d| seen.insert(d.clone(), ()).is_none());
    dirs
}

fn read_ld_conf(file: &Path, dirs: &mut Vec<PathBuf>, depth: u8) {
    if depth > 4 {
        return;
    }
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(pattern) = line.strip_prefix("include").map(str::trim) {
            for inc in expand_glob(pattern, file.parent().unwrap_or(Path::new("/"))) {
                read_ld_conf(&inc, dirs, depth + 1);
            }
        } else {
            dirs.push(PathBuf::from(line));
        }
    }
}

/// `dir/*.conf` and nothing fancier: the only shape `ld.so.conf` uses in practice.
fn expand_glob(pattern: &str, base: &Path) -> Vec<PathBuf> {
    let path = if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        base.join(pattern)
    };
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return vec![];
    };
    if let Some(suffix) = name.strip_prefix('*') {
        let dir = path.parent().unwrap_or(Path::new("/"));
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.ends_with(suffix))
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    } else {
        vec![path]
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn is_root() -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or_else(|_| std::env::var("USER").is_ok_and(|u| u == "root"))
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(
        name: &str,
        library: Option<&str>,
        command: Option<&str>,
        os: &[&str],
    ) -> SystemDependency {
        SystemDependency {
            name: name.into(),
            min_version: None,
            library: library.map(Into::into),
            command: command.map(Into::into),
            os: os.iter().map(|s| s.to_string()).collect(),
            packages: [
                ("arch", "webkit2gtk-4.1"),
                ("debian", "libwebkit2gtk-4.1-0"),
                ("fedora", "webkit2gtk4.1"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        }
    }

    fn host(release: &str, libs: &[PathBuf], root: bool) -> Host {
        Host {
            os: "linux".into(),
            os_release: Some(release.into()),
            lib_dirs: libs.to_vec(),
            path: vec![],
            is_root: root,
        }
    }

    #[test]
    fn a_distribution_is_known_by_its_id_or_what_it_is_like() {
        let family = |r: &str| host(r, &[], false).family();
        assert_eq!(family("ID=arch\n"), Some("arch"));
        assert_eq!(family("NAME=\"CachyOS Linux\"\nID=cachyos\n"), Some("arch"));
        assert_eq!(family("ID=ubuntu\nID_LIKE=debian\n"), Some("debian"));
        assert_eq!(
            family("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"),
            Some("fedora")
        );
        assert_eq!(
            family("ID=something-new\nID_LIKE=\"debian\"\n"),
            Some("debian")
        );
        assert_eq!(
            family("ID=opensuse-tumbleweed\nID_LIKE=\"opensuse suse\"\n"),
            Some("suse")
        );
        assert_eq!(family("ID=nixos\n"), None);
    }

    #[test]
    fn a_library_is_found_where_the_loader_looks_and_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let deps = vec![dep(
            "WebKitGTK 4.1",
            Some("libwebkit2gtk-4.1.so.0"),
            None,
            &["linux"],
        )];
        let h = host("ID=arch\n", &[dir.path().to_path_buf()], false);
        assert_eq!(missing(&deps, &h).len(), 1);
        std::fs::write(dir.path().join("libwebkit2gtk-4.1.so.0"), b"").unwrap();
        assert!(missing(&deps, &h).is_empty());
    }

    #[test]
    fn a_dependency_for_another_os_is_not_asked_for() {
        let deps = vec![dep(
            "WebKitGTK 4.1",
            Some("libwebkit2gtk-4.1.so.0"),
            None,
            &["linux"],
        )];
        let mut h = host("ID=arch\n", &[], false);
        h.os = "macos".into();
        assert!(missing(&deps, &h).is_empty());
    }

    #[test]
    fn a_command_must_be_executable_on_path() {
        let dir = tempfile::tempdir().unwrap();
        let deps = vec![dep("git", None, Some("git"), &[])];
        let mut h = host("ID=arch\n", &[], false);
        h.path = vec![dir.path().to_path_buf()];
        assert_eq!(missing(&deps, &h).len(), 1);
        let git = dir.path().join("git");
        std::fs::write(&git, b"#!/bin/sh\n").unwrap();
        assert_eq!(
            missing(&deps, &h).len(),
            1,
            "a file that cannot run is not the command"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(missing(&deps, &h).is_empty());
        }
    }

    #[test]
    fn the_command_is_the_familys_with_sudo_unless_root() {
        let deps = [
            dep("WebKitGTK 4.1", Some("a.so"), None, &[]),
            SystemDependency {
                packages: [("arch".to_string(), "gtk3 webkit2gtk-4.1".to_string())].into(),
                ..dep("GTK 3", Some("b.so"), None, &[])
            },
        ];
        let missing: Vec<_> = deps.iter().collect();
        assert_eq!(
            install_command(&missing, &host("ID=cachyos\n", &[], false)).unwrap(),
            [
                "sudo",
                "pacman",
                "-S",
                "--needed",
                "--noconfirm",
                "webkit2gtk-4.1",
                "gtk3"
            ],
            "a package named twice is asked for once"
        );
        assert_eq!(
            install_command(&missing[..1], &host("ID=debian\n", &[], true)).unwrap(),
            ["apt-get", "install", "-y", "libwebkit2gtk-4.1-0"]
        );
        let unknown = install_command(
            &missing,
            &host("ID=nixos\nPRETTY_NAME=\"NixOS 26.05\"\n", &[], false),
        );
        assert!(unknown.unwrap_err().contains("NixOS 26.05"));
        let unnamed = install_command(&missing, &host("ID=opensuse-leap\n", &[], false));
        assert!(unnamed
            .unwrap_err()
            .contains("no suse package for WebKitGTK 4.1"));
    }

    #[test]
    fn ld_so_conf_includes_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let confd = dir.path().join("ld.so.conf.d");
        std::fs::create_dir(&confd).unwrap();
        std::fs::write(
            dir.path().join("ld.so.conf"),
            "include ld.so.conf.d/*.conf\n/opt/one\n",
        )
        .unwrap();
        std::fs::write(confd.join("a.conf"), "# comment\n/opt/two\n").unwrap();
        std::fs::write(confd.join("b.txt"), "/opt/not-a-conf\n").unwrap();
        let mut dirs = vec![];
        read_ld_conf(&dir.path().join("ld.so.conf"), &mut dirs, 0);
        assert_eq!(dirs, [PathBuf::from("/opt/two"), PathBuf::from("/opt/one")]);
    }
}
