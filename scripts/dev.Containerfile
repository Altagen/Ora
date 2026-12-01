# The environment the gate runs cargo in when the host has none. The Rust version comes
# from rust-toolchain.toml (rustup reads it on first use), so this file names no version
# and cannot drift from the pin; the base only has to be recent enough to carry rustup.
FROM docker.io/library/rust:1-trixie

# nettle and clang are what `--all-features` (sequoia-openpgp) needs to build; pkg-config
# finds them. cargo-audit is the gate's dependency audit.
RUN apt-get update \
 && apt-get install -y --no-install-recommends nettle-dev clang libclang-dev pkg-config \
 && rm -rf /var/lib/apt/lists/*
RUN cargo install --locked cargo-audit
