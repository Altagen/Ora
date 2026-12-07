use anyhow::Result;

use crate::cli::args::UpdateArgs;
use crate::cli::commands::install;
use crate::config::global::InstallMode;
use crate::security::AuditLogger;
use crate::storage::database::{load_installed_db, save_installed_db};

pub async fn execute(args: UpdateArgs) -> Result<()> {
    let mut db = load_installed_db().await?;

    let packages_to_update: Vec<String> = if args.all {
        db.packages.keys().cloned().collect()
    } else if let Some(pkg) = args.package {
        vec![pkg]
    } else {
        anyhow::bail!("Specify a package name or use --all");
    };

    for package_name in packages_to_update {
        log::debug!("Checking updates for {}...", package_name);

        let installed = match db.packages.get(&package_name) {
            Some(pkg) => pkg.clone(),
            None => {
                // If updating a specific package (not --all), fail
                if !args.all {
                    anyhow::bail!("Package '{}' not installed", package_name);
                }
                // For --all, just skip packages that aren't installed
                log::warn!("Package '{}' not installed, skipping", package_name);
                continue;
            }
        };

        // Parse registry_source to determine how to load the .repo file
        let (repo_file_path, registry_name) =
            if let Some(file_path) = installed.registry_source.strip_prefix("file:") {
                // Package was installed from a local .repo file
                log::debug!(
                    "Package '{}' was installed from local file: {}",
                    package_name,
                    file_path
                );
                (Some(file_path.to_string()), None)
            } else if let Some(reg_name) = installed.registry_source.strip_prefix("registry:") {
                // Package was installed from a registry
                log::debug!(
                    "Package '{}' was installed from registry: {}",
                    package_name,
                    reg_name
                );
                (None, Some(reg_name.to_string()))
            } else {
                log::warn!(
                    "Unknown registry_source format for '{}': {}",
                    package_name,
                    installed.registry_source
                );
                log::warn!("Attempting to find package in registries...");
                (None, None)
            };

        let allow_insecure = installed.allow_insecure;
        let resolved = match install::resolve(
            &package_name,
            registry_name.as_deref(),
            repo_file_path.as_deref(),
            None,
            allow_insecure,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                if !args.all {
                    // The cause in the message itself: the top of an error chain is all
                    // that gets printed, and "could not check" alone explains nothing.
                    anyhow::bail!("Could not check '{package_name}' for updates: {e:#}");
                }
                log::warn!("Could not check '{}' for updates: {:#}", package_name, e);
                continue;
            }
        };

        if resolved.version == installed.version {
            println!("{} {} is up to date", package_name, installed.version);
            continue;
        }

        let started = std::time::Instant::now();
        crate::utils::ui::header(&format!(
            "Updating {} {} → {}",
            package_name, installed.version, resolved.version
        ));

        // The new version first, in its own directory; the old one goes only once the
        // new one is in place. Uninstalling first, as this did, left nothing installed
        // whenever the download or the checksum failed.
        let install_mode = if installed.install_mode == "system" {
            InstallMode::System
        } else {
            InstallMode::Userland
        };
        // A new version may need something the old one did not.
        install::check_dependencies(
            &package_name,
            &resolved.repo_config,
            args.install_deps,
            args.skip_deps,
        )?;
        let updated =
            install::fetch_and_deploy(&package_name, &resolved, install_mode, allow_insecure)
                .await?;

        let old_dir = std::path::PathBuf::from(&installed.install_dir);
        if old_dir != std::path::Path::new(&updated.install_dir) && old_dir.exists() {
            if let Err(e) = std::fs::remove_dir_all(&old_dir) {
                log::warn!("Could not remove {}: {}", old_dir.display(), e);
            }
        }
        // Links the new version did not recreate would point into the removed directory.
        for link in &installed.symlinks {
            if !updated.symlinks.contains(link) && std::path::Path::new(link).is_symlink() {
                let _ = std::fs::remove_file(link);
            }
        }

        let old_version = installed.version.clone();
        let new_version = updated.version.clone();
        db.packages.insert(package_name.clone(), updated);
        save_installed_db(&db).await?;

        let audit = AuditLogger::new()?;
        audit
            .log_uninstall(&package_name, &old_version, true)
            .await?;
        audit
            .log_install(&package_name, &new_version, &resolved.registry_source, true)
            .await?;

        println!(
            "✅ Updated {} {} → {} in {}",
            package_name,
            old_version,
            new_version,
            crate::utils::ui::human_duration(started.elapsed())
        );
    }

    Ok(())
}
