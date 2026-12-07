#!/bin/sh
# Install Ora for this account — no sudo, ever.
#
#   curl -fsSL https://raw.githubusercontent.com/Altagen/Ora/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/Altagen/Ora/main/install.sh | ORA_VERSION=0.2.10 sh
#
# What it does:
#   1. downloads the release for this system and checks it against the release's
#      SHA256SUMS.txt before running anything from it;
#   2. lets that binary install Ora as a package of its own (`ora install ora`): the
#      binary lands in ~/.local/share/ora/packages/ora/<version>, linked from
#      ~/.local/bin/ora, so `ora update ora` and `ora uninstall ora` work, without sudo;
#   3. says what to add to PATH, or which other copy of `ora` would come first.
#
# It never asks for root and never edits a shell file. For a machine several accounts
# share, the .deb, .rpm and .pkg of each release install Ora system-wide instead.
#
# Needs: a POSIX sh, curl, tar, and sha256sum or shasum.

set -eu

REPO="Altagen/Ora"
# The packages live in a repository of their own, not in Ora's.
REGISTRY_URL="https://github.com/Altagen/ora-registry.git"

say() { printf '%s\n' "$*"; }
fail() { printf 'ora install: %s\n' "$*" >&2; exit 1; }

# Everything runs from main(), called on the last line: a download cut short never
# executes half a script.
main() {
  [ "$(id -u)" = "0" ] && fail "run this as yourself, not as root: Ora installs into your home"

  for tool in curl tar uname mktemp; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is needed"
  done
  if command -v sha256sum >/dev/null 2>&1; then
    sha() { sha256sum "$1" | cut -d' ' -f1; }
  elif command -v shasum >/dev/null 2>&1; then
    sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
  else
    fail "sha256sum or shasum is needed to check the download"
  fi

  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) fail "$(uname -s) is not supported (Linux and macOS are)" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) fail "$(uname -m) is not supported (x86_64 and arm64 are)" ;;
  esac

  # The latest version, from the redirect GitHub answers releases/latest with: no API
  # call, so no rate limit.
  version="${ORA_VERSION:-}"
  if [ -z "$version" ]; then
    latest=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest") ||
      fail "could not reach GitHub to find the latest version"
    version=${latest##*/}
  fi
  case "$version" in
    '' | *[!0-9A-Za-z.+-]*) fail "unexpected version: '$version'" ;;
  esac

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT INT TERM
  archive="ora-${version}-${os}-${arch}.tar.gz"
  base="https://github.com/${REPO}/releases/download/${version}"

  say "Ora ${version} for ${os}-${arch}"
  curl -fsSL -o "$tmp/$archive" "$base/$archive" || fail "could not download $base/$archive"
  curl -fsSL -o "$tmp/SHA256SUMS.txt" "$base/SHA256SUMS.txt" || fail "could not download $base/SHA256SUMS.txt"

  # The line for exactly this file name, not one that merely ends with it.
  expected=$(awk -v f="$archive" '$2 == f || $2 == "*"f { print $1; exit }' "$tmp/SHA256SUMS.txt")
  [ -n "$expected" ] || fail "SHA256SUMS.txt has no line for $archive"
  actual=$(sha "$tmp/$archive")
  [ "$expected" = "$actual" ] ||
    fail "the download does not match its checksum (expected $expected, got $actual): nothing was installed"
  say "  checksum verified"

  tar -xzf "$tmp/$archive" -C "$tmp" ora || fail "the archive holds no ora binary"
  boot="$tmp/ora"
  chmod +x "$boot"

  # stdin is this script when it is piped into sh: nothing below may read it.
  if ! "$boot" registry list </dev/null 2>/dev/null | grep -q "$REGISTRY_URL"; then
    "$boot" registry add altagen "$REGISTRY_URL" </dev/null >/dev/null ||
      fail "could not add the Altagen registry"
  fi
  "$boot" registry sync </dev/null >/dev/null || fail "could not sync the registries"

  if "$boot" list </dev/null 2>/dev/null | grep -qE '^[[:space:]]*ora @ '; then
    say "  Ora is already installed by Ora: updating it"
    "$boot" update ora </dev/null
  elif [ -n "${ORA_VERSION:-}" ]; then
    "$boot" install ora --version "$version" </dev/null
  else
    "$boot" install ora </dev/null
  fi

  bin_dir="${XDG_BIN_HOME:-$HOME/.local/bin}"
  installed="$bin_dir/ora"
  [ -x "$installed" ] || fail "ora is not at $installed after the install"

  say ""
  say "Installed: $("$installed" --version 2>/dev/null) — $installed"
  say "Update it with 'ora update ora', remove it with 'ora uninstall ora'."

  case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *)
      say ""
      say "$bin_dir is not on your PATH. Add it to your shell's configuration:"
      say "  sh, bash, zsh:  export PATH=\"$bin_dir:\$PATH\""
      say "  fish:           fish_add_path $bin_dir"
      ;;
  esac

  # Another ora first on PATH would shadow this one: a system install, most likely.
  first=$(command -v ora 2>/dev/null || true)
  if [ -n "$first" ] && [ "$first" != "$installed" ]; then
    say ""
    say "Another ora comes first on your PATH: $first"
    say "Remove it to use this one — 'sudo rm $first', or your package manager's remove"
    say "if it came from a .deb, .rpm or .pkg."
  fi
}

main "$@"
