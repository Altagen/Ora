# The environment the gate runs cargo in when the host has none. The Rust version comes
# from rust-toolchain.toml (rustup reads it on first use), so this file names no version
# and cannot drift from the pin; the base only has to be recent enough to carry rustup.
FROM docker.io/library/rust:1-trixie

# cargo-audit is the gate's dependency audit. Nothing else is needed: git2 vendors
# libgit2 and OpenSSL, and builds them with the compiler the image already has.
RUN cargo install --locked cargo-audit
