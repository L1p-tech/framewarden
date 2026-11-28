#!/bin/sh
# Builds a portable release archive inside the Steam Runtime "sniper" SDK, so
# the app and both layers run on distributions with glibc 2.31 or newer.
# Output: dist/framewarden-<version>-x86_64.tar.gz
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="framewarden-$version-x86_64"

docker build -t framewarden-build packaging/portable
docker run --rm --user "$(id -u):$(id -g)" -v "$root:/src" -w /src \
    -e CARGO_HOME=/src/target-portable/cargo-home -e CARGO_TARGET_DIR=/src/target-portable \
    framewarden-build sh -c 'cargo build --locked --release --workspace &&
        cargo build --locked --release -p framewarden_layer --target i686-unknown-linux-gnu'

stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage/lib32"
cp target-portable/release/framewarden target-portable/release/libframewarden_layer.so "$stage/"
cp target-portable/i686-unknown-linux-gnu/release/libframewarden_layer.so "$stage/lib32/"
strip --strip-unneeded "$stage/framewarden" "$stage/libframewarden_layer.so" "$stage/lib32/libframewarden_layer.so"
cp assets/framewarden.desktop assets/framewarden.svg assets/framewarden.png LICENSE README.md packaging/portable/install.sh "$stage/"
tar -C dist -czf "dist/$name.tar.gz" "$name"
echo "dist/$name.tar.gz"
