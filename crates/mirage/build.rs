//! Windows: the icon, version info and manifest of Mirage.exe (buildkit). windows-gnu also links
//! WebView2 through WebView2Loader.dll (MSVC links it statically), so the DLL that
//! webview2-com-sys unpacked is copied next to Mirage.exe.

use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        buildkit::windows_resources(&buildkit::Resources {
            product: "Mirage",
            description: "Mirage - a private browser",
            version: env!("CARGO_PKG_VERSION"),
            file_name: "Mirage.exe",
            svg: include_str!("../../assets/logos/mirage.svg"),
            admin: false,
        });
        println!("cargo:rerun-if-changed=../../assets/logos/mirage.svg");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default().as_str() {
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => "x64",
    };
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let Some(build) = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")) else { return };
    let profile = build.parent().unwrap();

    // target/<profile>/build/webview2-com-sys[-<hash>][/<hash>]/out/<arch>/WebView2Loader.dll
    let mut found: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(build).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("webview2-com-sys") {
            find(&e.path(), arch, 3, &mut found);
        }
    }
    // On a clean build this script may run first: take the DLL from the crate sources.
    if found.is_empty() {
        let home = env::var_os("CARGO_HOME").map(PathBuf::from)
            .or_else(|| env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")).map(|h| PathBuf::from(h).join(".cargo")));
        for index in home.iter().flat_map(|h| fs::read_dir(h.join("registry").join("src"))).flatten().flatten() {
            for e in fs::read_dir(index.path()).into_iter().flatten().flatten() {
                let dll = e.path().join(arch).join("WebView2Loader.dll");
                if e.file_name().to_string_lossy().starts_with("webview2-com-sys-") && dll.is_file() {
                    found.push(dll);
                }
            }
        }
    }
    let newest = found.into_iter().max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    match newest {
        Some(dll) => {
            for dir in [profile.to_path_buf(), profile.join("deps")] {
                let _ = fs::copy(&dll, dir.join("WebView2Loader.dll"));
            }
        }
        None => println!("cargo:warning=WebView2Loader.dll not found; ship it next to Mirage.exe"),
    }
}

fn find(dir: &Path, arch: &str, depth: u32, found: &mut Vec<PathBuf>) {
    let dll = dir.join("out").join(arch).join("WebView2Loader.dll");
    if dll.is_file() {
        found.push(dll);
    }
    if depth == 0 {
        return;
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            find(&e.path(), arch, depth - 1, found);
        }
    }
}
