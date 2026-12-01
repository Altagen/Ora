#!/usr/bin/env bash
# The gate: everything that has to pass before a pull request, in one command.
#
#   bash scripts/gate.sh          all of it
#   ORA_GATE_OFFLINE=1 bash ...   without the e2e suites, which reach github.com
#
# Steps:
#   1. fmt, clippy (-D warnings), every test — unit and integration, including the local
#      install/update suite against a file:// registry and a 127.0.0.1 server
#   2. cargo audit
#   3. a release build
#   4. the e2e shell suites against that build, in a throwaway HOME
#
# Cargo runs on the host when there is one, else in scripts/dev.Containerfile through
# podman or docker — whichever is installed. The release binary from a container is a
# Linux one, so step 4 is skipped on another OS when the build ran in a container.
set -euo pipefail
cd "$(dirname "$0")/.."

say() { printf '\n\033[1m── %s\033[0m\n' "$1"; }

STEPS='cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo audit
cargo build --release --locked'

in_container=0
if command -v cargo >/dev/null 2>&1; then
  command -v cargo-audit >/dev/null 2>&1 || {
    echo "cargo-audit is missing: cargo install --locked cargo-audit" >&2
    exit 1
  }
  run() { sh -ec "$1"; }
else
  engine=$(command -v podman || command -v docker || true)
  [ -n "$engine" ] || {
    echo "Neither cargo nor podman/docker is installed; the gate needs one of them." >&2
    exit 1
  }
  in_container=1
  image=localhost/ora-dev:gate
  say "build environment ($engine, scripts/dev.Containerfile)"
  "$engine" build -q -t "$image" -f scripts/dev.Containerfile scripts >/dev/null
  # Named volumes, so crates and the toolchain rustup installs are fetched once.
  run() {
    "$engine" run --rm -v "$PWD":/w:Z -w /w \
      -v ora-cargo-registry:/usr/local/cargo/registry \
      -v ora-rustup:/usr/local/rustup \
      "$image" bash -ec "$1"
  }
fi

say "1-3/4  fmt, clippy, tests, audit, release build"
run "$STEPS"

if [ "${ORA_GATE_OFFLINE:-0}" = "1" ]; then
  say "4/4  e2e suites — skipped (ORA_GATE_OFFLINE=1)"
elif [ "$in_container" = "1" ] && [ "$(uname -s)" != "Linux" ]; then
  say "4/4  e2e suites — skipped (a Linux build cannot run on $(uname -s))"
else
  say "4/4  e2e suites (throwaway HOME, reaches github.com)"
  ORA_BINARY="$PWD/target/release/ora" bash tests/run_all_e2e.sh
fi

say "gate passed"
