#!/bin/sh
# Builds the interface for browsers into web/made. Teal then contains it.
# Needs: rustup target add wasm32-unknown-unknown
#        cargo install wasm-bindgen-cli --version 0.2.131 --locked
set -eu
cd "$(dirname "$0")/.."
cargo build --locked -p teal-web --profile web --target wasm32-unknown-unknown --target-dir target/web
wasm-bindgen --target web --no-typescript --remove-name-section --remove-producers-section --out-name teal --out-dir target/web/made \
  target/web/wasm32-unknown-unknown/web/teal_web.wasm
mkdir -p web/made
sed 's/teal_bg\.wasm/teal.wasm/' target/web/made/teal.js > web/made/teal.js
gzip -9 -n -c target/web/made/teal_bg.wasm > web/made/teal.wasm.gz
ls -l web/made
