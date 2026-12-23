#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
MBEDTLS_VERSION=${MBEDTLS_VERSION:-3.6.7}
WORK=${PINGGRID_SERVER_WORK:-/tmp/pinggrid-server-build}
PREFIX="$WORK/mbedtls-$MBEDTLS_VERSION/prefix"
SRC="$WORK/mbedtls-$MBEDTLS_VERSION/mbedtls-$MBEDTLS_VERSION"

if [ ! -f "$PREFIX/lib/libmbedtls.a" ]; then
    mkdir -p "$WORK/mbedtls-$MBEDTLS_VERSION"
    curl -fsSL --retry 3 -o "$WORK/mbedtls-$MBEDTLS_VERSION/mbedtls.tar.bz2" \
        "https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-$MBEDTLS_VERSION/mbedtls-$MBEDTLS_VERSION.tar.bz2"
    tar -xjf "$WORK/mbedtls-$MBEDTLS_VERSION/mbedtls.tar.bz2" -C "$WORK/mbedtls-$MBEDTLS_VERSION"
    make -C "$SRC" -j"$(nproc)" lib CFLAGS="-O2 -fPIC" >/dev/null
    mkdir -p "$PREFIX/include" "$PREFIX/lib"
    cp -a "$SRC/include/." "$PREFIX/include/"
    cp "$SRC/library/libmbedtls.a" "$SRC/library/libmbedx509.a" "$SRC/library/libmbedcrypto.a" "$PREFIX/lib/"
fi

TARGET=x86_64-unknown-linux-gnu
PINGGRID_MBEDTLS_DIR="$PREFIX" cargo build --profile server --target "$TARGET"
BIN="target/$TARGET/server/pinggrid"
[ -f "$BIN" ] || { echo "missing $BIN" >&2; exit 1; }

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/pinggrid-$VERSION-linux-x86_64"
cp "$BIN" "$STAGE/pinggrid-$VERSION-linux-x86_64/pinggrid"
cp config.example.toml LICENSE README.md "$STAGE/pinggrid-$VERSION-linux-x86_64/"
mkdir -p "$STAGE/pinggrid-ui"
cp ui/index.html ui/app.js ui/status.html ui/status.js ui/style.css ui/config.js ui/nginx.conf.example "$STAGE/pinggrid-ui/"
mkdir -p dist
tar -czf "dist/pinggrid-$VERSION-linux-x86_64.tar.gz" -C "$STAGE" "pinggrid-$VERSION-linux-x86_64"
tar -czf "dist/pinggrid-ui-$VERSION.tar.gz" -C "$STAGE" pinggrid-ui
ls -lh "dist/pinggrid-$VERSION-linux-x86_64.tar.gz" "dist/pinggrid-ui-$VERSION.tar.gz"
