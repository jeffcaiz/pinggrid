# PingGrid

Embedded-first latency monitor (SmokePing-like): ICMP / TCP / HTTP(S) probes with per-target egress selection, smoke charts, append-only persistence and webhook alerts. Primary target is OpenWrt routers (128 MB RAM + 32 MB NOR floor), generic Linux works too.

## Features

- **Probes**: ICMP (ICMPv4 and ICMPv6 raw sockets, single scheduler with >=20 ms spacing between any two packets), TCP connect, HTTP/HTTPS time-to-first-byte. HTTP options include `method` (GET/HEAD), `expect_status` (codes/ranges), `follow_redirects` (up to 3 hops), `user_agent` and custom `[target.headers]`. IPv6 works for all three (URL literals like `https://[2001:db8::1]/` and `ip = "2001:db8::1"` are supported).
- **HTTPS**: uses the system mbedTLS through a small C shim (`src/tls_shim.c`) and the system CA bundle, so TLS only costs a few KB of binary. Per-target `insecure` skips certificate verification for probing only (webhooks always verify).
- **Egress per target**: bind device, fwmark, DSCP/TOS, source IP.
- **Resolution**: system DNS by default; optional `ip = "x.x.x.x"` pinning (hostname kept for SNI/Host/cert) or `doh = "https://<ip>/dns-query"` over the target's own egress.
- **Storage**: memory-first with raw samples + 1m/5m/1h rollups; optional append-only persistence (`dir`), batched flush with one fsync, configurable retention. Raw points are per-cycle medians; 1m/5m/1h points are the arithmetic mean of valid per-cycle medians in each bucket (loss is weighted by packets sent). History is keyed by target `name`: changing address/IP/DoH/egress keeps the same series, renaming starts a new one. v0.1.0 legacy fingerprint directories are migrated when unambiguous; legacy mixed `r1h` files are quarantined as `r1h.legacy` and the 1h chart is rebuilt from retained raw samples.
- **Alerts**: per-target loss/latency thresholds with global defaults, `for_cycles` / `recover_cycles`, JSON `firing` / `resolved` webhook over HTTP(S). State evaluation is independent of delivery: webhook events carry stable IDs and retry with backoff; a slow webhook for one target does not block others.
- **Web API / UI**: hand-written minimal GET-only HTTP API, bearer token optional. UI is a separate static module (`pinggrid-ui`); LuCI wrapper (`luci-app-pinggrid`) reuses LuCI login with a sandboxed iframe and a proxy to the loopback daemon.
- **OpenWrt config**: UCI (`/etc/config/pinggrid`) is canonical; init generates `/etc/pinggrid/config.toml` via `genconfig.uc`. LuCI pages: Dashboard, Status, Targets, Alerts, Settings. The standalone UI also has a separate `status.html` page for service, probe, storage and alert-delivery diagnostics.

## Architecture

```
                 +-----------------------------+
 probes          |  pinggrid daemon            |  HTTP API (127.0.0.1:8099 by default)
 ICMP/TCP/HTTP ->|  - scheduler / stats        |<- /api/targets, /api/series
                 |  - storage / alerts         |-> optional static UI from ui_dir
                 +-----------------------------+
                              ^
        /etc/config/pinggrid (UCI) --genconfig.uc--> /etc/pinggrid/config.toml
                              ^
                 +-----------------------------+
                 |  luci-app-pinggrid          |  LuCI menu: Dashboard | Targets | Alerts | Settings
                 |  session/ACL + ucode proxy  |  (sandboxed iframe + pinggrid-ui assets)
                 +-----------------------------+
                              ^
                       ui/ (pinggrid-ui package -> /usr/share/pinggrid/ui)
```

The daemon has no embedded HTML; hosts that do not need a UI can install only the `pinggrid` package and use the API.

## Quick start (generic Linux)

Prebuilt generic-server artifacts (x86_64 Linux, glibc) are attached to GitHub Releases:

- `pinggrid-<version>-linux-x86_64.tar.gz`: daemon binary, `config.example.toml`, README, LICENSE. The binary links glibc dynamically and bundles mbedTLS statically (no runtime mbedTLS dependency), and is built with the `server` Cargo profile: standard release settings (opt-level 3, no LTO, unwinding panics, symbols retained for backtraces, debug info stripped), no UPX/sstrip.
- `pinggrid-ui-<version>.tar.gz`: bare static UI (`index.html`, `app.js`, `status.html`, `status.js`, `style.css`, `config.js`, `nginx.conf.example`), usable with any static web server; `status.html` is the independent service/probe/storage/notification diagnostics page.

The UI talks to the API at relative `/api/...` by default. Two ways to point it at the daemon:

1. **Same-origin reverse proxy (recommended)**: serve `pinggrid-ui/` at `/` and proxy `/api/` to the daemon (see `nginx.conf.example`). No API address or CORS configuration is needed.
2. **Separate origin**: edit `pinggrid-ui/config.js` and set `window.PINGGRID_API_BASE = 'http://server:8099'`; configure the daemon with a reachable `listen = "0.0.0.0:8099"` and `cors_origin` (the UI origin, or `"*"`). The daemon enables CORS headers and `OPTIONS` preflight only when `cors_origin` is set. The statically served `index.html` also accepts `<meta name="pinggrid-api-base" content="...">`.

The bare UI can also be served directly by the daemon: put the `pinggrid-ui/` files in a directory and set `ui_dir` to it.

To build the generic server binary and UI tarball locally (downloads and compiles mbedTLS 3.6.7 statically into a cache under `/tmp`):
```sh
./tools/build-server.sh
```
Outputs: `dist/pinggrid-<version>-linux-x86_64.tar.gz` and `dist/pinggrid-ui-<version>.tar.gz`.

For a quick development build against the host's system mbedTLS:

```sh
cargo build --release
./target/release/pinggrid config.example.toml
```

Host build needs a C compiler and mbedTLS development files (`mbedtls` on Arch, `libmbedtls-dev` on Debian/Ubuntu). Edit `config.example.toml` (TOML, comments supported) and put the `ui/` files on disk, then set `ui_dir = "/path/to/ui"` to serve the standalone UI from the daemon (or front it with any static server / reverse proxy).

See `config.example.toml` for all options: probe defaults, targets, `egress`, `ip`/`doh`, `insecure`, `[alert]` / `[target.alert]`. API endpoints:

- `GET /api/targets` — groups, latest values, alert state (token via `Authorization: Bearer <token>` or `?token=`)
- `GET /api/series?name=<target>&bucket=raw|1m|5m|1h` — chart points `[ts, median_us, min_us, max_us, loss_pct]`

## OpenWrt build

Packages are built as prebuilt-binary `.apk`s with the official OpenWrt SDK:

- `pinggrid`: daemon binary + procd init + UCI config + `genconfig.uc`
- `pinggrid-ui`: static UI files under `/usr/share/pinggrid/ui` (noarch)
- `luci-app-pinggrid`: LuCI menu/views/controller/ACL + `uci pinggrid` access (noarch)

### Local build requirements

- Linux x86_64 with `rsync`, `zstd`, `curl`
- Rust toolchain with `rust-src`, pinned to the version tested with `-Z build-std` (`1.100.1`); the OpenWrt script sets `RUSTC_BOOTSTRAP=1` and builds `std` with `optimize_for_size` + `panic=immediate-abort` for size
- OpenWrt SDK 25.12.6 for `mediatek/filogic` (aarch64_cortex-a53), extracted to `/tmp/sdk/openwrt-sdk-*` or pointed to by `OPENWRT_SDK`
- mbedTLS built inside the SDK staging tree (the SDK does not ship base packages):
  - copy `package/libs/mbedtls` from the OpenWrt `v25.12.6` source into `<sdk>/package/libs/`
  - `cd <sdk> && make defconfig && make package/libs/mbedtls/compile`

```sh
rustup toolchain install 1.100.1 --profile minimal --component rust-src
rustup default 1.100.1
./tools/build-apk.sh
ls dist/*.apk
```

Supported package architectures (`OPENWRT_ARCH`, default `aarch64_cortex-a53`):

| `OPENWRT_ARCH` | Rust target | OpenWrt SDK target | Devices (24.10/25.12/current) |
|---|---|---|---|
| `aarch64_cortex-a53` | `aarch64-unknown-linux-musl` | `mediatek/filogic` | 320 (mediatek/filogic, qualcommax, ...) |
| `x86_64` | `x86_64-unknown-linux-musl` | `x86/64` | 50 |
| `arm_cortex-a7_neon-vfpv4` | `armv7-unknown-linux-musleabihf` | `ipq40xx/generic` | 148 (ipq40xx, sunxi/cortexa7, ...) |

`tools/build-openwrt.sh` builds the dynamic musl daemon for the selected architecture (system mbedTLS, PIE, size-optimized std, sstrip; ~450 KB stripped ELF, no UPX), `tools/build-apk.sh` then builds all three packages and writes `dist/<name>-<version>-<arch>.apk`:

```sh
OPENWRT_ARCH=x86_64 ./tools/build-apk.sh
OPENWRT_ARCH=arm_cortex-a7_neon-vfpv4 ./tools/build-apk.sh
```

Other CPU archs (mips/mipsel — the largest ToH share — are Rust tier 3 and need separate build-std validation) can be added in `tools/arch.sh`, `build.rs`, `.cargo/config.toml` and the workflow matrix.

On the router:

```sh
apk add --allow-untrusted pinggrid-*.apk pinggrid-ui-*.apk luci-app-pinggrid-*.apk
/etc/init.d/pinggrid enable
/etc/init.d/pinggrid start
```

The service reads `/etc/config/pinggrid`. Configure targets and options from **Services → PingGrid** in LuCI (Dashboard / Targets / Alerts / Settings), or edit UCI directly; Save & Apply regenerates `/etc/pinggrid/config.toml` and restarts the service. The standalone API/UI listens on `127.0.0.1:8099` by default on OpenWrt, while the generic Linux `config.example.toml` uses `127.0.0.1:8080`.

## GitHub Actions

`.github/workflows/build.yml` builds all three OpenWrt architectures in a matrix plus the generic x86_64 server binary and bare UI on every push/PR and uploads the artifacts. Pushing a `v*` tag also creates/updates a GitHub Release with all apks, the two generic Linux tarballs and `SHA256SUMS`.

Each matrix job downloads the pinned OpenWrt 25.12.6 SDK, compiles mbedTLS in the SDK staging tree, installs Rust 1.100.1 + `rust-src`, and runs `tools/build-apk.sh` with the matching `OPENWRT_ARCH`. Packages are unsigned; install with `apk add --allow-untrusted`.

## Notes and trade-offs

- OpenWrt binaries are standard stripped ELF executables (no UPX): squashfs/UBIFS/JFFS2 already compress packages, and UPX would add self-decompression startup/memory overhead for only a few KiB less compressed flash. They are built with `-Z build-std`/`panic=immediate-abort`: panics terminate immediately without a message/backtrace. If a future Rust upgrade changes the unstable flags, the build fails visibly; pin `RUST_TOOLCHAIN` to the tested version.
- The HTTP server only accepts `GET`, caps request size/time, rejects path traversal, compares tokens in constant time, and is meant to stay on loopback (use LuCI or a reverse proxy).
- ICMP probing is serialized with >=20 ms spacing to coexist with vendor flood protections that drop closely spaced echo requests.

## License

MIT (see `LICENSE`).
