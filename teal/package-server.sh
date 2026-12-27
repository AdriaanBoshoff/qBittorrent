#!/bin/sh
# Builds dist/Teal-Server-<version>-linux-x86_64.tar.gz. It runs on every 64-bit Linux.
# Run in Linux, or in WSL. First build the interface for browsers: sh web/build.sh
# Needs musl-tools and: rustup target add x86_64-unknown-linux-musl
set -eu
cd "$(dirname "$0")"
[ -s web/made/teal.wasm.gz ] || { echo "Run web/build.sh first." >&2; exit 1; }
target=${CARGO_TARGET_DIR:-target/linux}
cargo build --release --locked --no-default-features --features engine --bin teal-server \
  --target x86_64-unknown-linux-musl --target-dir "$target"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name=Teal-Server-$version
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name" dist
cp "$target/x86_64-unknown-linux-musl/release/teal-server" "$work/$name/"
cp server/install.sh server/teal.service "$work/$name/"
cp server/readme.txt "$work/$name/Read me.txt"
# Made by package.ps1.
[ -f "dist/Teal-$version/Licences.txt" ] && cp "dist/Teal-$version/Licences.txt" "$work/$name/"
chmod 755 "$work/$name" "$work/$name/teal-server"
chmod 644 "$work/$name"/*.*
tar -C "$work" --owner=0 --group=0 -czf "dist/$name-linux-x86_64.tar.gz" "$name"
sha256sum "dist/$name-linux-x86_64.tar.gz"
