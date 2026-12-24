#!/bin/sh
# Build the OpenWrt daemon binary for one package architecture: dynamic musl,
# linked with the OpenWrt SDK toolchain and the SDK-built libmbedtls, built
# against a size-optimized std with immediate-abort panics, then stripped.
#
# Env: OPENWRT_ARCH (aarch64_cortex-a53 | x86_64 | arm_cortex-a7_neon-vfpv4),
#      OPENWRT_SDK (defaults to /tmp/sdk/<matching sdk>).
# Prerequisites: OpenWrt SDK, rust-src component.
set -e
cd "$(dirname "$0")/.."
. ./tools/arch.sh
SDK="${OPENWRT_SDK:-$(ls -d /tmp/sdk/$SDK_GLOB 2>/dev/null | sort | tail -1)}"
if [ -z "$SDK" ] || [ ! -d "$SDK/staging_dir" ]; then
  echo "OpenWrt SDK for $ARCH not found: set OPENWRT_SDK" >&2
  exit 1
fi
if [ ! -d "$(rustc --print sysroot)/lib/rustlib/src/rust/library" ]; then
  echo "rust-src is required: rustup component add rust-src" >&2
  exit 1
fi
export OPENWRT_SDK="$SDK"
export STAGING_DIR="$SDK/staging_dir"
GCC=$(ls "$STAGING_DIR"/toolchain-*/bin/*-openwrt-linux-musl*-gcc 2>/dev/null | head -1)
AR=$(ls "$STAGING_DIR"/toolchain-*/bin/*-openwrt-linux-musl*-ar 2>/dev/null | head -1)
if [ -z "$GCC" ]; then
  echo "no *-openwrt-linux-musl*-gcc toolchain in $STAGING_DIR" >&2
  exit 1
fi
TRIPLE_UPPER=$(printf '%s' "$RUST_TARGET" | tr 'a-z-' 'A-Z_')
TRIPLE_UNDER=$(printf '%s' "$RUST_TARGET" | tr '-' '_')
eval "export CARGO_TARGET_${TRIPLE_UPPER}_LINKER=\"\$GCC\""
eval "export CC_${TRIPLE_UNDER}=\"\$GCC\""
eval "export AR_${TRIPLE_UNDER}=\"\$AR\""
# Unstable -Z options on the stable toolchain (verified with rustc 1.100.1).
export RUSTC_BOOTSTRAP=1
export RUSTFLAGS="-C link-self-contained=no -C target-feature=-crt-static -C link-arg=-Wl,--allow-shlib-undefined -Zunstable-options -Cpanic=immediate-abort"
cargo build --release --target "$RUST_TARGET" \
  -Z build-std=std,panic_abort \
  -Z build-std-features=optimize_for_size
BIN="target/$RUST_TARGET/release/pinggrid"
# Standard stripped ELF (no UPX): OpenWrt squashfs/UBIFS/JFFS2 already
# compress, and UPX would add startup/memory overhead for ~5 KiB less flash.
SSTRIP=$(ls "$SDK"/staging_dir/host/bin/sstrip 2>/dev/null | head -1)
[ -n "$SSTRIP" ] && "$SSTRIP" -z "$BIN"
ls -la "$BIN"
