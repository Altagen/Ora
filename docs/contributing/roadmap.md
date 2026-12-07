# Ora — Roadmap

This roadmap is not a commitment or timeline. Items represent areas that could be improved if contributors are interested. Security fixes always take priority over new features.

---

## Release Philosophy

Ora follows [Semantic Versioning](https://semver.org/):

- **Major** (x.0.0) — Breaking changes
- **Minor** (0.x.0) — New features, backward compatible
- **Patch** (0.0.x) — Bug fixes, security updates

Security fixes are released immediately as patch versions with a clear advisory.

---

## ✅ Recently Shipped

- **0.2.12** — the Altagen registry lives in a repository of its own
  ([Altagen/ora-registry](https://github.com/Altagen/ora-registry)): a config still pointing
  at Ora's repository is moved when it is loaded, and a registry whose address changed is
  cloned afresh. A directory of `.repo` files, `~/.config/ora/repos.d` and
  `/etc/ora/repos.d`, read before the registries and refused when someone else could have
  written it. A failed sync and a failed update check say why.
- **0.2.11** — an install says what it does: one line per step (dependencies, download,
  checksum, extraction, install, link), a progress bar with speed and time left in a
  terminal and plain lines elsewhere, the post-install script's command before and its
  result after (a failure shown with its error, no longer a line in a log), the total
  time; `--quiet` and `--verbose`.
- **install.sh** — `curl … | sh` installs Ora for the account, never as root: the release
  is checked against `SHA256SUMS.txt`, then Ora installs itself as a package, so
  `ora update ora` and `ora uninstall ora` work without sudo. System-wide installs are the
  `.deb`, `.rpm` and `.pkg`.
- **0.2.10** — system dependencies: a `.repo` declares the libraries and commands a
  package needs and the package that provides each, per distribution family; Ora checks
  before downloading, prints the exact command, and runs it with the person's agreement
  (`[y/N]`, `--install-deps`), or installs anyway with `--skip-deps`.
- **0.2.9** — every redirect hop is checked like the first URL (it was followed unchecked,
  so a public URL could reach a private or loopback address); `allow_redirects`,
  `max_redirects`, `max_download_size`, `https_only`, `allowed_schemes` and
  `timeout_seconds` apply; `trusted_hosts` lets a private artifact server (Nexus,
  artifact-keeper) through by name, IP or CIDR, without opening the whole private network;
  tests run on Linux arm64, and on macOS arm64 when possible.
- **0.2.8** — checksum lines match the file name exactly (`ends_with` vouched for other
  files); update installs before it removes; Ora installs and updates itself; tar keeps
  permission bits; `block_localhost` applies; integration tests run in CI, with a local
  install/update suite and `scripts/gate.sh`.

---

## 🔴 Critical — Security Hardening

### GPG Signature Verification
Full implementation of package signature verification using GPG/PGP.
- Detached signature (`.sig`) support
- GPG keyring management and key trust verification
- Signature validation before extraction

**Impact**: Prevents installation of tampered packages.

---

### Script Sandboxing
Isolate post-installation scripts to prevent arbitrary code execution.
- **Linux**: bubblewrap (namespaces) + seccomp (syscall filtering)
- Read-only filesystem outside install directory
- No network access by default, timeout enforcement

**Impact**: Limits damage from malicious post-install scripts.

---

### `--system` Installs
`sudo ora install --system` runs a package's post-install script as root: `rite --install`
then writes the launcher entry into root's home, where no one sees it. Ora itself is now
installed per account (`install.sh`), and a shared machine has the system packages. Decide
whether `--system` stays (and learns `--prefix /usr/local` for post-install scripts) or is
deprecated in favour of installs per account.

---

### Script Settings That Are Only Displayed
`scripts.enabled`, `scripts.require_confirmation` and `scripts.block_public_registry_scripts`
are shown by `ora security` and read by nothing: a post-install script runs after a `[y/N]`
whatever they say, and `--insecure` is the only way past the question.
- `enabled = false` refuses every script; `block_public_registry_scripts` refuses one from a
  `public` registry
- `require_confirmation = false` skips the question without `--insecure` and the other
  checks it lowers

**Impact**: A setting that reads as protection and is not one.

---

### Template Injection Fixes
Unsafe `resolve_template()` usage in provider implementations.
- `src/providers/gitlab.rs` — template resolution without escaping
- `src/providers/custom_api.rs` — user-controlled variables

**Impact**: Prevents command injection and path traversal.

---

### Environment Variable Filtering
Filter sensitive environment variables from post-install scripts.
- SSH keys, API tokens, AWS credentials, database credentials
- Whitelist of safe variables, configurable exceptions

**Impact**: Prevents credential leakage to post-install scripts.

---

## 🟡 High Priority

### Registry Signing
GPG signatures for registry repositories.
- Sign registry commits, verify on clone/pull
- Trusted keyring management, reject unsigned registries

### SLSA Provenance
Support for [SLSA](https://slsa.dev/) provenance attestations.
- Parse and validate in-toto attestations
- Verify build platform and parameters, display to users

### Better Error Messages *(ongoing)*
- Contextual suggestions for common failures
- Links to relevant documentation
- Structured JSON output for scripting

### TLS Certificate Pinning
The certificate pinning config exists but validation is not implemented.
- SHA-256 fingerprint validation with pin rotation

### TOCTOU Race Conditions
Fix time-of-check-time-of-use issues in `src/installer/deployer.rs` and `src/installer/extractor.rs`.
- Atomic operations, file locking during critical sections, re-verification

### Binary Signature Verification
Platform-specific binary signature verification.
- macOS: codesign, Windows: Authenticode, Linux: ELF signatures

### Package Shadowing Prevention
Enforce `fail_on_ambiguous_package` — currently configured but not checked.

### Audit Log Integrity
HMAC-SHA256 signatures on audit log entries to detect tampering.

---

## 🟢 Medium Priority

### Offline Mode & Lockfile

Support for air-gapped and network-restricted environments.

**Lockfile** (`ora.lock`):
```bash
ora lock                    # Generate lockfile from installed packages
ora install --locked        # Install exact versions from lockfile
```

**Offline install**:
```bash
ora download windsurf prometheus   # Pre-fetch packages
ora install --offline windsurf     # Install from cache only
ora install --prefer-cache kubectl # Prefer cache, fall back to network
```

**Cache management**:
```bash
ora cache list / stats / clean
ora cache export --output cache.tar.gz
ora cache import cache.tar.gz
```

**Cache structure**:
```
~/.cache/ora/
├── downloads/        # Cached archives
├── metadata/         # Cached .repo files
└── index.db          # SQLite index
```

---

### Version Pinning
Lockfile mechanism (`ora.lock`) for reproducible installations — exact versions and checksums pinned per package.

### `ora lint` — Repository Validation
Validate `.repo` files before publishing.
```bash
ora lint package.repo           # Validate single file
ora lint packages/*.repo        # Validate directory
ora lint package.repo --format json  # CI/CD output
```
Checks: TOML syntax, required fields, URL template variables, security config, platform mappings.

### Per-Registry Private Network Trust
`network.trusted_hosts` (0.2.9) is global: a listed host is reachable from every
registry's packages, public ones included. Finer: honour the registry's `trust_level`
(`public` / `private`, stored but barely read) so that only packages from a registry
marked private may reach private addresses. Needs the package's origin passed down to
the HTTP client.

### Private Registry Auth
- SSH keys for git-based registries
- HTTP Basic Auth and token-based auth (GitHub, GitLab)
- Secure per-registry credential storage

### Progress Indicators
Parallel operation tracking (an `update --all` that downloads several packages at once).
The bar, the step lines, `--quiet` and `--verbose` shipped in 0.2.11.

### Shell Completions
```bash
ora completions bash > /etc/bash_completion.d/ora
ora completions zsh > /usr/share/zsh/site-functions/_ora
ora completions fish > ~/.config/fish/completions/ora.fish
```

### Git Force Checkout
Respect `allow_force_checkout` config in Git provider — currently ignored.

### JSON/TOML Size Limits
Downloads honour `network.max_download_size` since 0.2.9, counted as the body arrives.
Text and JSON responses (`get_text`, `get_json`: version discovery, provider APIs) are
still read whole, without a limit.

### E2E Suites Without the Network
`tests/*.sh` clone from github.com, so CI does not run them. Move what they check into Rust
integration tests against a `file://` registry and a 127.0.0.1 server, as
`tests/integration_local_update.rs` does, and retire the scripts.

### macOS arm64 Test Coverage
The macOS arm64 archive is cross-compiled on an Intel runner. Its tests run on the arm64
pool only as a best-effort job, because that pool often hands out no runner. Make it a
required check once GitHub's capacity allows it.

### Content-Type Validation
Validate HTTP response content types match expectations (JSON, binary, etc.).

---

## ⚪ Low Priority

### Self-Update
`ora update ora` works since 0.2.8: `ora.repo` installs Ora from its releases, and an
update deploys the new version before removing the old one. What is left is a dedicated
`ora self-update` that does not need the registry, and a check that the running binary is
the one Ora manages.

### Download Resume
HTTP Range requests for resuming interrupted downloads with exponential backoff.

### Dry Run Mode
```bash
ora install --dry-run package    # Preview without executing
ora update --dry-run --all
```

### Package Aliasing
```toml
# ~/.config/ora/config.toml
[aliases]
k = "kubectl"
tf = "terraform"
```

### Regex Execution Timeout
Hard timeout for regex operations to prevent ReDoS attacks.

### Archive Magic Bytes
Detect archive type by content (magic bytes), not just file extension.

### Antivirus Integration
Optional ClamAV (Linux/macOS) or Windows Defender integration — scan archives before extraction.

---

## Contributing

- Pick any item from this roadmap
- Open an issue to discuss your approach before implementing
- Submit a PR with your implementation
- Security fixes are always welcome and will be prioritized

**References**: [OWASP Top 10](https://owasp.org/www-project-top-ten/) — [SLSA Framework](https://slsa.dev/) — [Sigstore](https://www.sigstore.dev/)
