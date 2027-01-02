//! Warn a native Termux build when `proot` is missing.
//!
//! Compiling Graft does not need `proot`. A warning keeps the build going and
//! names the package to install before `graft run`.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=PREFIX");
    println!("cargo::rerun-if-env-changed=PATH");

    let target = env::var("TARGET").unwrap_or_default();
    let host = env::var("HOST").unwrap_or_default();
    if target != "aarch64-linux-android" || host != "aarch64-linux-android" {
        return;
    }

    let Some(prefix) = env::var_os("PREFIX").filter(|value| !value.is_empty()) else {
        return;
    };
    let prefix = PathBuf::from(prefix);
    if prefix.is_absolute() {
        println!(
            "cargo::rerun-if-changed={}",
            prefix.join("bin/proot").display()
        );
    }

    if locate_proot(&prefix, env::var_os("PATH")).is_some() {
        return;
    }

    println!("cargo::warning=proot is missing; run `pkg install proot`");
}

fn locate_proot(prefix: &Path, path: Option<OsString>) -> Option<PathBuf> {
    if prefix.is_absolute() {
        let candidate = prefix.join("bin/proot");
        if usable_binary(&candidate) {
            return Some(candidate);
        }
    }
    let path = path?;
    for entry in env::split_paths(&path) {
        if !entry.is_absolute() {
            continue;
        }
        let candidate = entry.join("proot");
        if usable_binary(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn usable_binary(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}
