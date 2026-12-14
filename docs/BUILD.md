# Build

## Host (desktop/browser dev)

Prereqs: Node 20+, Rust (stable; crates use edition 2024). Tauri 2 host
prerequisites for your OS (e.g. webkit2gtk-4.1 on Linux) are only
needed for the desktop shell, not for the core tests or the browser UI.

```bash
npm install
./scripts/check.sh    # fmt, clippy (core), core tests, tsc, Vite build
npm run dev           # browser UI on http://localhost:1420
npm run tauri dev     # desktop shell (needs Tauri host libs)
```

`scripts/check.sh` prints PASS/FAIL per stage and runs: rustfmt check
(`core/` + `src-tauri/`), clippy on `core/` with `-D warnings`,
`cargo test` for `core/`, `tsc --noEmit`, and the Vite production
build. It does not build Android.

## Android (opt-in)

The Android project is generated under `src-tauri/gen/android/`.
Build it with the Tauri CLI (JDK 21 and the Android SDK/NDK installed,
`rustup target add aarch64-linux-android`):

```bash
npm run tauri android build
```

Release signing is environment-driven — no secret lives in the repo.
Export all three variables (keystore outside the repo) before a
release build; the build fails naming any missing variable:

```bash
export ZUZUPASS_KEYSTORE=/path/to/release.keystore
export ZUZUPASS_KEYSTORE_PASS=...
export ZUZUPASS_KEY_ALIAS=...
```

See the signing configuration in
`src-tauri/gen/android/app/build.gradle.kts`. Debug builds do not
need signing variables.
