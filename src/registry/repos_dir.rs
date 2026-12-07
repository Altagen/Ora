//! Package definitions dropped into a directory, the way `/etc/yum.repos.d/` works.
//!
//! A `<name>.repo` in `~/.config/ora/repos.d/` — or in `/etc/ora/repos.d/`, for what an
//! administrator or a system package provides — makes `ora install <name>` work with no
//! registry and no option. Nothing is cloned and nothing is synced: a `.repo` holds no
//! version, only where releases are, so one file serves every later update.
//!
//! It is one more place definitions are read from, beside git registries and direct-URL
//! ones, and it is read first: a file put there by hand is the person's own choice. A
//! machine without these directories behaves exactly as before.
//!
//! **Trust.** A `.repo` says what to download and may carry a post-install script, so a
//! file here is trusted like the config itself — and refused when anyone else could have
//! written it: the file and its directory must belong to this user or to root, and be
//! writable by nobody else. Refused loudly, never skipped: skipping would quietly fall back
//! to a registry's package of the same name.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

use crate::config::repo::RepoConfig;
use crate::storage::paths::Paths;

/// The system-wide directory. `ORA_SYSTEM_REPOS_DIR` moves it, for tests.
fn system_dir() -> PathBuf {
    std::env::var_os("ORA_SYSTEM_REPOS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/ora/repos.d"))
}

/// The directories read, in order: the user's own, then the system's.
pub fn dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(config) = Paths::config_dir() {
        dirs.push(config.join("repos.d"));
    }
    dirs.push(system_dir());
    dirs
}

/// Refuse a path someone else could have written.
#[cfg(unix)]
fn check_trusted(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta =
        std::fs::metadata(path).with_context(|| format!("could not read {}", path.display()))?;
    // Our own uid, as `installer::dependencies` reads it: the process's own /proc entry,
    // and where there is no /proc (macOS), the owner of the home directory.
    let me = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .ok()
        .or_else(|| dirs::home_dir().and_then(|h| std::fs::metadata(h).ok().map(|m| m.uid())));
    let owner = meta.uid();
    if owner != 0 && me.is_some_and(|me| me != owner) {
        bail!(
            "{} belongs to another user (uid {owner}): refusing to read package definitions from it",
            path.display()
        );
    }
    if meta.mode() & 0o022 != 0 {
        bail!(
            "{} is writable by other users (mode {:o}): refusing to read package definitions \
             from it. Fix it with: chmod go-w {}",
            path.display(),
            meta.mode() & 0o777,
            path.display()
        );
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_trusted(_path: &Path) -> Result<()> {
    Ok(())
}

/// The same refusal for a definition read again by its path — an update of a package
/// installed from repos.d — so a file loosened after the install is not trusted on the
/// strength of having been trusted once. A file anywhere else (`--repo`) is the caller's
/// business, as before.
pub fn check_if_dropped(file: &Path) -> Result<()> {
    check_if_dropped_in(&dirs(), file)
}

fn check_if_dropped_in(dirs: &[PathBuf], file: &Path) -> Result<()> {
    let Some(parent) = file.parent() else {
        return Ok(());
    };
    if dirs.iter().any(|d| d == parent) && file.exists() {
        check_trusted(parent)?;
        check_trusted(file)?;
    }
    Ok(())
}

/// The definition of `package` in the first directory that has `<package>.repo`, with the
/// file it came from; `None` when no directory has one.
pub fn find(package: &str) -> Result<Option<(RepoConfig, PathBuf)>> {
    find_in(&dirs(), package)
}

fn find_in(dirs: &[PathBuf], package: &str) -> Result<Option<(RepoConfig, PathBuf)>> {
    // A name is a file name here: nothing that could leave the directory.
    if package.is_empty() || package.contains(['/', '\\']) || package.starts_with('.') {
        return Ok(None);
    }
    for dir in dirs {
        let file = dir.join(format!("{package}.repo"));
        if !file.is_file() {
            continue;
        }
        check_trusted(dir)?;
        check_trusted(&file)?;
        let content = std::fs::read_to_string(&file)
            .with_context(|| format!("could not read {}", file.display()))?;
        let config: RepoConfig = toml::from_str(&content)
            .with_context(|| format!("{} is not a valid .repo file", file.display()))?;
        if config.name != package {
            bail!(
                "{} declares the package \"{}\": the file must be named {}.repo",
                file.display(),
                config.name,
                config.name
            );
        }
        return Ok(Some((config, file)));
    }
    Ok(None)
}

/// Every package the directories define, with its file — the first directory wins a name.
/// A directory that cannot be listed is skipped: listing is for `ora search`, and the
/// refusal belongs to the install that would use the file.
pub fn list() -> Vec<(String, PathBuf)> {
    list_in(&dirs())
}

fn list_in(dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut here: Vec<(String, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "repo"))
            .filter_map(|p| {
                let name = p.file_stem()?.to_str()?.to_string();
                Some((name, p))
            })
            .collect();
        here.sort();
        for (name, path) in here {
            if !found.iter().any(|(n, _)| n == &name) {
                found.push((name, path));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = r#"
name = "tool"
description = "A tool"
repo_version = 1

[source]
type = "github-releases"
repo = "someone/tool"

[source.download]
url = "https://github.com/someone/tool/releases/download/{version}/tool-{os}-{arch}.tar.gz"

[install]
binaries = ["tool"]

[security]
allow_insecure = true
"#;

    fn dir_with(name: &str, content: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(name), content).unwrap();
        tighten(dir.path());
        tighten(&dir.path().join(name));
        dir
    }

    #[cfg(unix)]
    fn tighten(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if path.is_dir() { 0o755 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    fn tighten(_path: &Path) {}

    #[test]
    fn a_file_dropped_in_the_directory_is_a_package() {
        let dir = dir_with("tool.repo", REPO);
        let (config, file) = find_in(&[dir.path().to_path_buf()], "tool")
            .unwrap()
            .expect("found");
        assert_eq!(config.name, "tool");
        assert_eq!(file, dir.path().join("tool.repo"));
        // Another name is simply not there: the registries are asked next.
        assert!(find_in(&[dir.path().to_path_buf()], "other")
            .unwrap()
            .is_none());
        assert_eq!(
            list_in(&[dir.path().to_path_buf()]),
            [("tool".to_string(), dir.path().join("tool.repo"))]
        );
    }

    #[test]
    fn no_directory_is_no_package_and_no_error() {
        let missing = PathBuf::from("/nonexistent/ora/repos.d");
        assert!(find_in(std::slice::from_ref(&missing), "tool")
            .unwrap()
            .is_none());
        assert!(list_in(&[missing]).is_empty());
    }

    #[test]
    fn the_users_directory_comes_before_the_systems() {
        let user = dir_with("tool.repo", REPO);
        let system = dir_with("tool.repo", &REPO.replace("A tool", "The system's tool"));
        let dirs = [user.path().to_path_buf(), system.path().to_path_buf()];
        let (config, file) = find_in(&dirs, "tool").unwrap().unwrap();
        assert_eq!(config.description, "A tool");
        assert_eq!(file, user.path().join("tool.repo"));
        assert_eq!(list_in(&dirs).len(), 1, "one name, listed once");
    }

    #[test]
    fn a_file_named_for_another_package_is_refused() {
        let dir = dir_with("other.repo", REPO);
        let err = find_in(&[dir.path().to_path_buf()], "other")
            .unwrap_err()
            .to_string();
        assert!(err.contains("declares the package \"tool\""), "{err}");
    }

    #[test]
    fn a_name_cannot_leave_the_directory() {
        let dir = dir_with("tool.repo", REPO);
        for name in ["../tool", "sub/tool", ".hidden", ""] {
            assert!(
                find_in(&[dir.path().to_path_buf()], name)
                    .unwrap()
                    .is_none(),
                "{name:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_or_directory_others_can_write_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir_with("tool.repo", REPO);
        let file = dir.path().join("tool.repo");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        let err = find_in(&[dir.path().to_path_buf()], "tool")
            .unwrap_err()
            .to_string();
        assert!(err.contains("writable by other users"), "{err}");

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = find_in(&[dir.path().to_path_buf()], "tool")
            .unwrap_err()
            .to_string();
        assert!(err.contains("writable by other users"), "{err}");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(find_in(&[dir.path().to_path_buf()], "tool")
            .unwrap()
            .is_some());

        // Read again by its path, as an update does: loosened since, refused; and a file
        // outside repos.d is not this module's to judge.
        let dirs = [dir.path().to_path_buf()];
        assert!(check_if_dropped_in(&dirs, &file).is_ok());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(check_if_dropped_in(&dirs, &file).is_err());
        let elsewhere = dir_with("tool.repo", REPO);
        let loose = elsewhere.path().join("tool.repo");
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(check_if_dropped_in(&dirs, &loose).is_ok());
    }
}
