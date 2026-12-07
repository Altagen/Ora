use anyhow::{Context, Result};
use chrono::Utc;
use std::path::Path;

use crate::cli::args::InstallArgs;
use crate::config::global::InstallMode;
use crate::config::installed::InstalledPackage;
use crate::config::local_metadata::LocalMetadata;
use crate::config::repo::RepoConfig;
use crate::config::GlobalConfig;
use crate::installer::{dependencies, run_post_install, Deployer, Downloader, Extractor, Verifier};
use crate::providers::create_provider;
use crate::registry::RegistryManager;
use crate::security::{AuditLogger, SecurityWarningManager};
use crate::storage::cache::Cache;
use crate::storage::database::{load_global_config, load_installed_db, save_installed_db};
use crate::utils::platform::{default_arch_mapping, default_os_mapping, Platform};
use crate::utils::ui;

pub async fn execute(args: InstallArgs) -> Result<()> {
    // Check if this is a local installation
    if args.local.is_some() {
        return execute_local_install(args).await;
    }

    log::info!("Installing package: {}", args.package);

    let (package_name, registry_name) = split_package_spec(&args.package);
    let install_mode = if args.system {
        InstallMode::System
    } else {
        InstallMode::Userland
    };

    // Check if already installed
    let mut db = load_installed_db().await?;
    if db.packages.contains_key(&package_name) {
        log::warn!("Package '{}' is already installed", package_name);
        println!(
            "Package '{}' is already installed. Use 'ora update' to upgrade.",
            package_name
        );
        return Ok(());
    }

    let started = std::time::Instant::now();
    let resolved = resolve(
        &package_name,
        registry_name.as_deref(),
        args.repo.as_deref(),
        args.version.as_deref(),
        args.allow_insecure,
    )
    .await?;
    ui::header(&format!(
        "{} {} ({})",
        package_name,
        resolved.version,
        source_label(&resolved.registry_source)
    ));
    // Before anything is downloaded: a package that cannot start is not worth fetching.
    check_dependencies(
        &package_name,
        &resolved.repo_config,
        args.install_deps,
        args.skip_deps,
    )?;
    let installed_package =
        fetch_and_deploy(&package_name, &resolved, install_mode, args.allow_insecure).await?;

    db.packages.insert(package_name.clone(), installed_package);
    save_installed_db(&db).await?;

    AuditLogger::new()?
        .log_install(
            &package_name,
            &resolved.version,
            &resolved.registry_source,
            true,
        )
        .await?;

    println!(
        "✅ Successfully installed {} {} in {}",
        package_name,
        resolved.version,
        ui::human_duration(started.elapsed())
    );

    Ok(())
}

/// Where a package came from, as the header names it.
fn source_label(source: &str) -> String {
    match source.split_once(':') {
        Some(("registry", name)) => format!("registry {name}"),
        Some(("file", path)) => format!("from {path}"),
        _ => source.to_string(),
    }
}

/// What the checksum step checked.
fn checksum_label(repo: &RepoConfig, version: &str, allow_insecure: bool) -> String {
    match &repo.security.checksum {
        Some(c) => {
            let url = c.url.replace("{version}", version);
            let file = url
                .rsplit('/')
                .next()
                .unwrap_or("checksum file")
                .to_string();
            format!(
                "{} verified · {file}",
                format!("{:?}", c.algorithm).to_lowercase()
            )
        }
        None if allow_insecure || repo.security.allow_insecure => {
            "none declared (insecure)".to_string()
        }
        None => "none declared".to_string(),
    }
}

/// `~/.local/bin/rite` rather than `/home/someone/.local/bin/rite`.
fn home_relative(path: &str) -> String {
    match dirs::home_dir().map(|h| h.to_string_lossy().into_owned()) {
        Some(home) if path.starts_with(&home) => format!("~{}", &path[home.len()..]),
        _ => path.to_string(),
    }
}

/// The system dependencies `repo` declares, checked and, with the person's agreement,
/// installed (`installer::dependencies`).
pub(crate) fn check_dependencies(
    package: &str,
    repo: &RepoConfig,
    install: bool,
    skip: bool,
) -> Result<()> {
    let deps = repo
        .metadata
        .as_ref()
        .map(|m| m.dependencies.as_slice())
        .unwrap_or(&[]);
    let policy = if skip {
        dependencies::Policy::Skip
    } else if install {
        dependencies::Policy::Install
    } else {
        dependencies::Policy::Ask
    };
    dependencies::ensure(package, deps, policy)
}

/// `name` or `name@registry`.
fn split_package_spec(spec: &str) -> (String, Option<String>) {
    match spec.split_once('@') {
        Some((name, registry)) => (name.to_string(), Some(registry.to_string())),
        None => (spec.to_string(), None),
    }
}

/// What a package resolves to before anything is downloaded: its definition, where that
/// came from, the version to fetch, and this platform's names in its URLs.
pub(crate) struct Resolved {
    pub repo_config: RepoConfig,
    pub registry_source: String,
    pub version: String,
    pub os: String,
    pub arch: String,
}

/// Find the package definition and the version to install — `version`, or the highest
/// non-prerelease one the source lists. Nothing is written.
pub(crate) async fn resolve(
    package_name: &str,
    registry_name: Option<&str>,
    repo_file: Option<&str>,
    version: Option<&str>,
    allow_insecure: bool,
) -> Result<Resolved> {
    let (repo_config, registry_source) = if let Some(repo_file) = repo_file {
        // A file in repos.d is trusted only while nobody else can write it — checked each
        // time it is read, an update included.
        crate::registry::repos_dir::check_if_dropped(std::path::Path::new(repo_file))?;
        let content = tokio::fs::read_to_string(repo_file)
            .await
            .context("Failed to read .repo file")?;
        let config =
            toml::from_str::<RepoConfig>(&content).context("Failed to parse .repo file")?;
        // Absolute, so `ora update` finds the file again from any directory.
        let absolute = std::fs::canonicalize(repo_file)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| repo_file.to_string());
        (config, format!("file:{}", absolute))
    } else if let Some(registry) = registry_name {
        let (config, reg_name) =
            RegistryManager::find_package_in_specific_registry(package_name, registry).await?;
        (config, format!("registry:{}", reg_name))
    } else if let Some((config, file)) = crate::registry::repos_dir::find(package_name)? {
        // A definition dropped into repos.d: the person's own, read before any registry.
        // Recorded like `--repo`, so `ora update` reads the same file again.
        (config, format!("file:{}", file.display()))
    } else {
        let (config, reg_name) = RegistryManager::find_package(package_name).await?;
        (config, format!("registry:{}", reg_name))
    };

    // Check security warnings BEFORE starting installation
    // SECURITY: Do NOT silently ignore config load failures - they could be permission issues
    // that prevent security settings from being applied
    let global_config = match load_global_config().await {
        Ok(config) => config,
        Err(e) => {
            log::warn!("Failed to load global configuration: {}", e);
            eprintln!("⚠️  Warning: Could not load configuration file");
            eprintln!("   {}", e);
            eprintln!("   Using default configuration (this may affect security settings)");
            eprintln!();
            GlobalConfig::default()
        }
    };
    SecurityWarningManager::check_and_warn(&repo_config, allow_insecure, &global_config)?;

    let platform = Platform::detect();
    let os_mapping = {
        let map = repo_config.get_os_map();
        if map.is_empty() {
            default_os_mapping()
        } else {
            map
        }
    };
    let arch_mapping = {
        let map = repo_config.get_arch_map();
        if map.is_empty() {
            default_arch_mapping()
        } else {
            map
        }
    };
    let os = platform.map_os(&os_mapping);
    let arch = platform.map_arch(&arch_mapping);
    log::info!(
        "Platform: {} ({}), Arch: {} ({})",
        platform.os,
        os,
        platform.arch,
        arch
    );

    let version = match version {
        Some(v) => v.to_string(),
        None => {
            let provider = create_provider(&repo_config)?;
            let versions = provider.list_versions().await?;
            versions
                .iter()
                .filter(|v| !v.prerelease)
                .max_by(|a, b| {
                    // Use semver comparison if possible, fallback to string comparison
                    match (
                        semver::Version::parse(&a.tag),
                        semver::Version::parse(&b.tag),
                    ) {
                        (Ok(v_a), Ok(v_b)) => v_a.cmp(&v_b),
                        _ => a.tag.cmp(&b.tag),
                    }
                })
                .context("No versions available")?
                .tag
                .clone()
        }
    };

    Ok(Resolved {
        repo_config,
        registry_source,
        version,
        os,
        arch,
    })
}

/// Download, verify, extract and deploy one resolved version, and describe what was put
/// where. The installed database is the caller's to update.
///
/// Each version deploys to its own directory and the binary links are replaced only at
/// the end, so a failure anywhere before that leaves an installed version untouched.
pub(crate) async fn fetch_and_deploy(
    package_name: &str,
    resolved: &Resolved,
    install_mode: InstallMode,
    allow_insecure: bool,
) -> Result<InstalledPackage> {
    let provider = create_provider(&resolved.repo_config)?;
    let version = &resolved.version;
    log::debug!("Installing version: {}", version);

    let download_url = provider
        .get_download_url(version, &resolved.os, &resolved.arch)
        .await?;
    log::debug!("Download URL: {}", download_url);

    // Strip trailing slashes from URL before extracting filename
    let filename = download_url
        .trim_end_matches('/')
        .split('/')
        .next_back()
        .context("Invalid download URL")?;
    if filename.is_empty() {
        anyhow::bail!(
            "Failed to extract filename from download URL: {}\n\
             The URL appears to be invalid. Please check the .repo file's download URL template.",
            download_url
        );
    }

    let download_path = Cache::download_path(filename)?;
    ui::detail(&download_url);
    let (bytes, took) = Downloader::new()?
        .download_with_progress(&download_url, &download_path, filename)
        .await?;
    ui::step(
        "Downloaded",
        &format!(
            "{filename} · {} · {}",
            ui::human_bytes(bytes),
            ui::human_duration(took)
        ),
    );

    Verifier::new()?
        .verify(
            &download_path,
            &resolved.repo_config,
            version,
            &resolved.os,
            &resolved.arch,
            allow_insecure,
        )
        .await?;
    ui::step(
        "Checksum",
        &checksum_label(&resolved.repo_config, version, allow_insecure),
    );

    let extract_dir = Cache::download_path(&format!("{}_extract", package_name))?;
    Extractor::extract(&download_path, &extract_dir)?;
    let files = walkdir::WalkDir::new(&extract_dir)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .count();
    ui::step(
        "Extracted",
        &format!("{files} file{}", if files == 1 { "" } else { "s" }),
    );
    ui::detail(&extract_dir.display().to_string());

    let deployment = Deployer::deploy(
        &extract_dir,
        &resolved.repo_config.install,
        install_mode.clone(),
        package_name,
        version,
    )?;

    ui::step("Installed", &home_relative(&deployment.install_dir));
    for link in &deployment.symlinks {
        ui::step("Linked", &home_relative(link));
    }

    if let Some(post_install_script) = &resolved.repo_config.install.post_install {
        let install_dir = std::path::PathBuf::from(&deployment.install_dir);
        run_post_install(
            post_install_script,
            &install_dir,
            version,
            &resolved.repo_config.install.env,
            allow_insecure,
        )
        .await?;
    }

    Ok(InstalledPackage {
        schema_version: crate::config::migrations::CURRENT_SCHEMA_VERSION.to_string(),
        name: package_name.to_string(),
        version: version.clone(),
        installed_at: Utc::now(),
        install_mode: format!("{:?}", install_mode).to_lowercase(),
        install_dir: deployment.install_dir.clone(),
        files: deployment.files,
        symlinks: deployment.symlinks,
        registry_source: resolved.registry_source.clone(),
        checksums: Default::default(),
        allow_insecure,
        metadata: Default::default(),
    })
}

async fn execute_local_install(args: InstallArgs) -> Result<()> {
    let archive_path = args
        .local
        .as_ref()
        .context("Local archive path is required but was not provided")?;

    // Require metadata file
    let metadata_path = args
        .metadata
        .as_ref()
        .context("--metadata is required for local installations")?;

    log::debug!("Installing from local archive: {}", archive_path);

    // Load and validate metadata
    let metadata_content = tokio::fs::read_to_string(metadata_path)
        .await
        .context("Failed to read metadata file")?;
    let metadata: LocalMetadata =
        toml::from_str(&metadata_content).context("Failed to parse metadata file")?;
    metadata.validate()?;

    // Determine install mode
    let install_mode = if args.system {
        InstallMode::System
    } else {
        InstallMode::Userland
    };

    // Check if already installed
    let mut db = load_installed_db().await?;
    if db.packages.contains_key(&metadata.name) {
        log::warn!("Package '{}' is already installed", metadata.name);
        println!(
            "Package '{}' is already installed. Uninstall it first or use a different name.",
            metadata.name
        );
        return Ok(());
    }

    // Copy archive to cache and extract
    let archive_path = Path::new(archive_path);
    if !archive_path.exists() {
        anyhow::bail!("Archive file not found: {}", archive_path.display());
    }

    let cache_archive_path = Cache::download_path(&format!(
        "{}-{}-local.tar.gz",
        metadata.name, metadata.version
    ))?;
    tokio::fs::copy(archive_path, &cache_archive_path)
        .await
        .context("Failed to copy archive to cache")?;

    // Extract archive
    let extract_dir = Cache::download_path(&format!("{}_extract", metadata.name))?;
    Extractor::extract(&cache_archive_path, &extract_dir)?;

    // Deploy package
    let install_config = crate::config::repo::InstallConfig {
        mode: None, // Mode is passed separately to Deployer::deploy
        binaries: metadata.binaries.clone(),
        files: vec![],
        post_install: None,
        env: Default::default(),
    };

    let deployment = Deployer::deploy(
        &extract_dir,
        &install_config,
        install_mode.clone(),
        &metadata.name,
        &metadata.version,
    )?;

    // Update installed database
    let installed_package = InstalledPackage {
        schema_version: crate::config::migrations::CURRENT_SCHEMA_VERSION.to_string(),
        name: metadata.name.clone(),
        version: metadata.version.clone(),
        installed_at: Utc::now(),
        install_mode: format!("{:?}", install_mode).to_lowercase(),
        install_dir: deployment.install_dir.clone(),
        files: deployment.files,
        symlinks: deployment.symlinks,
        registry_source: format!("local:{}", archive_path.display()),
        checksums: Default::default(),
        allow_insecure: args.allow_insecure,
        metadata: Default::default(),
    };

    db.packages.insert(metadata.name.clone(), installed_package);
    save_installed_db(&db).await?;

    // Audit log
    AuditLogger::new()?
        .log_install(&metadata.name, &metadata.version, "local", true)
        .await?;

    println!(
        "✅ Successfully installed {} {} from local archive",
        metadata.name, metadata.version
    );

    Ok(())
}
