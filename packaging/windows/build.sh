#!/usr/bin/env bash
# Cross-build the Windows receiver in Docker.
#   build.sh check   cargo check for x86_64-pc-windows-gnu
#   build.sh build   release build (phonecam.exe, phonecam_vcam.dll, dev tools)
#   build.sh dist    build + installer -> dist/phonecam-setup-<version>.exe
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
image=phonecam-winbuild
target=x86_64-pc-windows-gnu

docker build -q -t "$image" "$here" >/dev/null

run() {
    docker run --rm \
        -u "$(id -u):$(id -g)" \
        -v "$repo:/src" \
        -v phonecam-winbuild-cargo:/cargo-home \
        -e CARGO_HOME=/cargo-home \
        -e CARGO_TARGET_DIR=/src/receiver/target \
        -e HOME=/tmp \
        -e CXXSTDLIB=static=stdc++ \
        -w /src/receiver \
        "$image" "$@"
}

# The named volume is created root-owned; hand it to the caller once.
docker run --rm -v phonecam-winbuild-cargo:/cargo-home "$image" \
    chown "$(id -u):$(id -g)" /cargo-home

case "${1:-build}" in
check) run cargo check --release --target "$target" --workspace ;;
build) run cargo build --release --target "$target" --workspace ;;
dist)
    run cargo build --release --target "$target" --workspace
    version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/receiver/Cargo.toml" | head -1)"
    mkdir -p "$repo/dist"
    run makensis -V2 -DVERSION="$version" \
        -DBIN=/src/receiver/target/$target/release \
        -DOUT=/src/dist/phonecam-setup-$version.exe \
        /src/packaging/windows/phonecam.nsi
    echo "dist/phonecam-setup-$version.exe"
    ;;
*) echo "usage: $0 check|build|dist" >&2; exit 2 ;;
esac
