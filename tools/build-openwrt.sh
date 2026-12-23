#!/bin/sh
# Build the OpenWrt package binary: dynamic aarch64/musl, linked with the
# OpenWrt SDK toolchain and the SDK-built libmbedtls (device provides
# libmbedtls.so.21, libmbedx509.so.7, libmbedcrypto.so.16), built against a
# size-optimized std with immediate-abort panics, then packed with UPX.
#
# Prerequisites: OpenWrt SDK (OPENWRT_SDK or /tmp/sdk/openwrt-sdk-*),
# rust-src component (rustup component add rust-src), upx.
set -e
cd "$(dirname "$0")/.."
SDK="${OPENWRT_SDK:-$(ls -d /tmp/sdk/openwrt-sdk-* 2>/dev/null | head -1)}"
if [ -z "$SDK" ] || [ ! -d "$SDK/staging_dir" ]; then
  echo "OpenWrt SDK not found: set OPENWRT_SDK" >&2
  exit 1
fi
if ! command -v upx >/dev/null 2>&1; then
  echo "upx is required (pacman -S upx)" >&2
  exit 1
fi
if [ ! -d "$(rustc --print sysroot)/lib/rustlib/src/rust/library" ]; then
  echo "rust-src is required: rustup component add rust-src" >&2
  exit 1
fi
export OPENWRT_SDK="$SDK"
export STAGING_DIR="$SDK/staging_dir"
GCC=$(ls "$STAGING_DIR"/toolchain-*/bin/aarch64-openwrt-linux-musl-gcc 2>/dev/null | head -1)
AR=$(ls "$STAGING_DIR"/toolchain-*/bin/aarch64-openwrt-linux-musl-ar 2>/dev/null | head -1)
if [ -z "$GCC" ]; then
  echo "no aarch64-openwrt-linux-musl-gcc in $STAGING_DIR" >&2
  exit 1
fi
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$GCC"
export CC_aarch64_unknown_linux_musl="$GCC"
export AR_aarch64_unknown_linux_musl="$AR"
# Unstable -Z options on the stable toolchain (verified with rustc 1.100.1).
# Rebuild std for size and make panics abort immediately without formatting.
export RUSTC_BOOTSTRAP=1
export RUSTFLAGS="-C link-self-contained=no -C target-feature=-crt-static -C link-arg=-Wl,--allow-shlib-undefined -Zunstable-options -Cpanic=immediate-abort"
cargo build --release --target aarch64-unknown-linux-musl \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size
BIN=target/aarch64-unknown-linux-musl/release/pinggrid
if ! upx -t "$BIN" >/dev/null 2>&1; then
  # sstrip (drop section header table / trailing zeros) before UPX saves ~0.5 KB.
  SSTRIP=$(ls "$SDK"/staging_dir/host/bin/sstrip 2>/dev/null | head -1)
  [ -n "$SSTRIP" ] && "$SSTRIP" -z "$BIN"
  upx --lzma -q "$BIN"
fi
ls -la "$BIN"
