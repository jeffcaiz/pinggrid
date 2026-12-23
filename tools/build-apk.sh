#!/bin/sh
# Build the OpenWrt .apk for pinggrid using the SDK's package system.
# Requires a built binary from tools/build-openwrt.sh and a configured SDK.
set -e
cd "$(dirname "$0")/.."
. ./tools/arch.sh
SDK="${OPENWRT_SDK:-$(ls -d /tmp/sdk/$SDK_GLOB 2>/dev/null | sort | tail -1)}"
if [ -z "$SDK" ] || [ ! -d "$SDK/staging_dir" ]; then
  echo "OpenWrt SDK for $ARCH not found: set OPENWRT_SDK" >&2
  exit 1
fi
export OPENWRT_ARCH="$ARCH"
export OPENWRT_SDK="$SDK"
./tools/build-openwrt.sh
PKGDIR="$SDK/package/pinggrid"
rm -rf "$PKGDIR"
mkdir -p "$PKGDIR"
cp -a openwrt/. "$PKGDIR/"
cp -a ui "$PKGDIR/ui"
cp "target/$RUST_TARGET/release/pinggrid" "$PKGDIR/pinggrid"
VER=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sed -i "s/^PKG_VERSION:=.*/PKG_VERSION:=$VER/" "$PKGDIR/Makefile"
LUCIDIR="$SDK/package/luci-app-pinggrid"
rm -rf "$LUCIDIR"
mkdir -p "$LUCIDIR"
cp -a luci-app-pinggrid/. "$LUCIDIR/"
sed -i "s/^PKG_VERSION:=.*/PKG_VERSION:=$VER/" "$LUCIDIR/Makefile"
(
  cd "$SDK"
  grep -q '^CONFIG_PACKAGE_pinggrid=' .config 2>/dev/null || echo "CONFIG_PACKAGE_pinggrid=m" >> .config
  grep -q '^CONFIG_PACKAGE_pinggrid-ui=' .config 2>/dev/null || echo "CONFIG_PACKAGE_pinggrid-ui=m" >> .config
  make defconfig >/dev/null
  make package/pinggrid/compile V=s
  make package/luci-app-pinggrid/compile V=s
)
mkdir -p dist
found=0
for APK in $(find "$SDK/bin/packages" -type f \( -name 'pinggrid-*.apk' -o -name 'luci-app-pinggrid-*.apk' \) | sort); do
  BASE=$(basename "$APK" .apk)
  cp "$APK" "dist/${BASE}-${ARCH}.apk"
  echo "built dist/${BASE}-${ARCH}.apk"
  found=1
done
[ "$found" = 1 ] || { echo "pinggrid .apk not found under $SDK/bin/packages" >&2; exit 1; }
