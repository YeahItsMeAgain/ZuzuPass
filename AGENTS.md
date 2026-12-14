# ZuzuPass — agent notes

Tauri 2 companion app for the ZUZU bus scan flow, mirroring the
KF32FPV layout (which mirrors PocketLibrary). Implemented: headless
core (`core/`), thin shell with login/scan/profile/ticket commands
(`src-tauri/`), and the React UI (`src/`). See `README.md`.

## Layout (mirrors KF32FPV / PocketLibrary)

- `core/` — headless Rust crate (edition 2024): scan validation
  (F-004), `codeOperator` derivation + base36 stop-name encoding
  (F-007), EAN-13 check digit. No Tauri, no Android, no network deps;
  host `cargo test` with golden vectors beside the code.
- `src-tauri/` — Tauri 2 shell. Thin commands over `core/`
  (`validate_scan`, `base36_encode`, login/profile commands,
  `run_profile`).
- `src/` — React + TypeScript UI. `src/platform/` is the only UI↔native
  seam: `types.ts` contract, `tauri.ts` real adapter, `mock/` browser
  mock used by Vite dev (mirrors the core rules in `shared.ts`).
- `docs/` — build notes. Design/how-to/validation truth lives in the
  external zuzu notebook; do not copy it here.
- `scripts/check.sh` — the gate (below).

## Gates

`./scripts/check.sh` — prints PASS/FAIL per stage: rustfmt check,
clippy (`core/`, `-D warnings`), core `cargo test`, `tsc --noEmit`,
Vite production build. Android builds are opt-in (see
`docs/BUILD.md`); host builds must stay green. Run `npm install`
first on a fresh checkout.

## Hard rules

- `core/` stays dependency-free and host-testable. New logic gets
  `#[cfg(test)]` golden vectors beside it (KF32FPV style).
- UI talks to native code only through `src/platform/`; components
  never call `invoke` directly.
- Network and token handling live Rust-side only — never in webview
  storage.
- Release builds only: use `scripts/release.sh` (signed, arm64).
  Never produce debug Android builds (`--debug` is refused by the script).
- Never reuse the `il.idf.zuzu` package name or a `zuzu://` deep-link
  scheme. Identifier is `io.github.yeahitsmeagain.zuzupass`
  (treat as permanent once anything is installed from it).
- Do not modify the external zuzu notebook from this project; it is
  read-only context here.
