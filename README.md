# Mirage

A minimal private browser that never tells a site you left its tab (Windows, Linux, Android).

Downloads (Windows installer, Linux binary): **Releases**, on the right.

## Build

```sh
cargo build -p mirage --release          # Windows: Mirage.exe (+ WebView2Loader.dll on gnu)
cargo build -p mirage-setup --release    # Windows: MirageSetup.exe, Mirage inside
crates/mirage/android/build.sh           # Android APK
```

Linux needs GTK 3 and WebKitGTK 4.1 (`webkit2gtk-4.1`). Details: [crates/mirage/README.md](crates/mirage/README.md).

## Layout

```
crates/mirage/        the browser (desktop + android/)
crates/mirage-setup/  its installer
crates/buildkit/    build-time helpers (icons, Windows resources)
assets/             logo
```
