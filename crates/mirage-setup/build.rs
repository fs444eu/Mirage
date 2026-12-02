//! The installer carries Mirage inside it: the release build of Mirage.exe and WebView2Loader.dll
//! (build them first: `cargo build -p mirage --release`), plus its own icon and manifest.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let release = env::var_os("MIRAGE_RELEASE_DIR").map(PathBuf::from).unwrap_or_else(|| root.join("target/release"));
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    for name in ["Mirage.exe", "WebView2Loader.dll"] {
        let src = release.join(name);
        fs::copy(&src, out.join(name)).unwrap_or_else(|e| {
            panic!("{} is missing ({e}): run `cargo build -p mirage --release` first", src.display())
        });
        println!("cargo:rerun-if-changed={}", src.display());
    }
    println!("cargo:rerun-if-env-changed=MIRAGE_RELEASE_DIR");

    buildkit::windows_resources(&buildkit::Resources {
        product: "Mirage Setup",
        description: "Mirage Setup",
        version: env!("CARGO_PKG_VERSION"),
        file_name: "MirageSetup.exe",
        svg: include_str!("../../assets/logos/mirage.svg"),
        admin: false,
    });
    println!("cargo:rerun-if-changed=../../assets/logos/mirage.svg");
}
