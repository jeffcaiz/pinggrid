# Shared arch mapping for the OpenWrt build scripts (POSIX sh).
# Usage: OPENWRT_ARCH=<packagearch> . tools/arch.sh
ARCH="${OPENWRT_ARCH:-aarch64_cortex-a53}"
case "$ARCH" in
  aarch64_cortex-a53)
    RUST_TARGET="aarch64-unknown-linux-musl"
    SDK_GLOB="openwrt-sdk-*-mediatek-filogic_*"
    ;;
  x86_64)
    RUST_TARGET="x86_64-unknown-linux-musl"
    SDK_GLOB="openwrt-sdk-*-x86-64_*"
    ;;
  arm_cortex-a7_neon-vfpv4)
    RUST_TARGET="armv7-unknown-linux-musleabihf"
    SDK_GLOB="openwrt-sdk-*-ipq40xx-generic_*"
    ;;
  *)
    echo "unsupported OPENWRT_ARCH: $ARCH (supported: aarch64_cortex-a53, x86_64, arm_cortex-a7_neon-vfpv4)" >&2
    exit 1
    ;;
esac
