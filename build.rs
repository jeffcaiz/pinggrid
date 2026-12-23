use std::path::{Path, PathBuf};
use std::process::Command;

// Compiles src/tls_shim.c against mbedTLS headers. Host builds use the system
// mbedtls package; OpenWrt builds use the OpenWrt SDK staging tree.
fn main() {
    println!("cargo:rerun-if-changed=src/tls_shim.c");
    println!("cargo:rerun-if-env-changed=OPENWRT_SDK");
    println!("cargo:rerun-if-env-changed=PINGGRID_MBEDTLS_DIR");
    let target = std::env::var("TARGET").unwrap();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let obj = out.join("tls_shim.o");

    let static_root = std::env::var("PINGGRID_MBEDTLS_DIR").ok().map(PathBuf::from);
    let (cc, inc, libdir): (String, PathBuf, Option<PathBuf>) = if target.contains("musl") {
        let sdk = find_sdk().expect("OpenWrt SDK not found: set OPENWRT_SDK to the openwrt-sdk-* directory");
        let staging = sdk.join("staging_dir");
        let tgt = find_dir(&staging, "target-", |d| d.join("usr/include/mbedtls/ssl.h").exists())
            .expect("no staging_dir/target-*/ with mbedtls headers; build package/libs/mbedtls in the SDK first");
        let gcc = find_cross_gcc(&staging)
            .unwrap_or_else(|| panic!("no *-openwrt-linux-musl*-gcc toolchain in {}", staging.display()));
        (gcc.to_string_lossy().into_owned(), tgt.join("usr/include"), Some(tgt.join("usr/lib")))
    } else if let Some(root) = &static_root {
        let cc = std::env::var(format!("CC_{}", target.replace('-', "_")))
            .or_else(|_| std::env::var("CC"))
            .unwrap_or_else(|_| "cc".into());
        (cc, root.join("include"), Some(root.join("lib")))
    } else {
        (
            std::env::var("CC").unwrap_or_else(|_| "cc".into()),
            PathBuf::from("/usr/include"),
            None,
        )
    };

    let mut cmd = Command::new(&cc);
    cmd.args(["-Os", "-fPIC", "-Wall", "-Wno-unused-function", "-c", "src/tls_shim.c", "-o"])
        .arg(&obj)
        .arg(format!("-I{}", inc.display()));
    if target.contains("musl") {
        if let Ok(sdk) = std::env::var("OPENWRT_SDK") {
            cmd.env("STAGING_DIR", Path::new(&sdk).join("staging_dir"));
        } else if let Some(sdk) = find_sdk() {
            cmd.env("STAGING_DIR", sdk.join("staging_dir"));
        }
    }
    let status = cmd.status().expect("run C compiler");
    assert!(status.success(), "failed to compile tls_shim.c with {cc}");

    // Emit the object and libraries together, in order: some OpenWrt toolchains
    // link with --as-needed, which would drop -lmbedtls if it precedes the object.
    println!("cargo:rustc-link-arg={}", obj.display());
    if !target.contains("musl") && static_root.is_some() {
        let libdir = libdir.as_ref().unwrap();
        for lib in ["mbedtls", "mbedx509", "mbedcrypto"] {
            println!("cargo:rustc-link-arg={}", libdir.join(format!("lib{lib}.a")).display());
        }
    } else {
        if let Some(libdir) = libdir {
            println!("cargo:rustc-link-arg=-L{}", libdir.display());
        }
        println!("cargo:rustc-link-arg=-lmbedtls");
        println!("cargo:rustc-link-arg=-lmbedx509");
        println!("cargo:rustc-link-arg=-lmbedcrypto");
    }
}

fn find_sdk() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("OPENWRT_SDK") {
        let p = PathBuf::from(p);
        if p.join("staging_dir").is_dir() {
            return Some(p);
        }
    }
    let root = Path::new("/tmp/sdk");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("openwrt-sdk-")).unwrap_or(false)
                && p.join("staging_dir").is_dir()
        })
        .collect();
    dirs.sort();
    dirs.pop()
}

fn find_dir(parent: &Path, prefix: &str, ok: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with(prefix)).unwrap_or(false) && ok(p))
        .collect();
    dirs.sort();
    dirs.pop()
}

fn find_cross_gcc(staging: &Path) -> Option<PathBuf> {
    for e in std::fs::read_dir(staging).ok()? {
        let tc = e.ok()?.path();
        let name = tc.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !tc.is_dir() || !name.starts_with("toolchain-") {
            continue;
        }
        let mut bins: Vec<PathBuf> = std::fs::read_dir(tc.join("bin"))
            .ok()?
            .filter_map(|b| b.ok().map(|b| b.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with("-gcc") && n.contains("-openwrt-linux-musl"))
                    .unwrap_or(false)
            })
            .collect();
        bins.sort();
        if let Some(gcc) = bins.pop() {
            return Some(gcc);
        }
    }
    None
}
