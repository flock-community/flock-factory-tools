//! Compiles bubblewrap on Linux, with the C compiler that Rust links with there.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const SOURCES: [&str; 6] = [
    "bubblewrap.c",
    "bind-mount.c",
    "network.c",
    "utils.c",
    "chroot_realpath.c",
    "safe_openat.c",
];

fn main() {
    println!("cargo::rerun-if-changed=vendor");
    println!("cargo::rerun-if-changed=include");
    println!("cargo::rerun-if-env-changed=CC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets it")).join("bwrap");
    let compiler = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let built = Command::new(&compiler)
        .args([
            "-std=gnu11",
            "-O2",
            "-D_GNU_SOURCE",
            "-Iinclude",
            "-Ivendor",
            "-o",
        ])
        .arg(&out)
        .args(SOURCES.map(|name| format!("vendor/{name}")))
        .status();
    match built {
        Ok(status) if status.success() => {}
        other => panic!("bubblewrap was not built with {compiler:?}: {other:?}"),
    }
}
