# ZuzuPass

Save your regular buses once, then turn a fresh scan into a server-issued
ride-ticket QR on your Android phone.

## What it does

1. **Save your buses.** Add a bus by scanning its validator QR/barcode with
   the camera, importing a photo of the code, or pasting the code. Pick the
   route, departure (first) stop, and destination once; the profile is saved
   on-device and available offline.
2. **Create a ticket.** Pick a saved bus and confirm. ZuzuPass requests a
   fresh server approval for that ride, then calls `createRide`.
3. **Show the ticket.** The server-issued ticket QR is shown fullscreen
   (immersive, screen kept awake) for inspection, with its remaining time.
   A persistent notification stays up while the ticket is active: tap it to
   reopen the ticket, or use its **Close** action to discard the ticket.

The daily flow needs no device location and no fake-GPS app: approval and
`createRide` use the saved first-stop coordinates from the bus profile. A
manual location for a single ride is available under Advanced.

Diagnostics are on-device: view the journal, run server probes, copy the
log as JSON, or export a ZIP bundle for troubleshooting.

Build details live in [`docs/BUILD.md`](docs/BUILD.md); release steps are in
[`docs/RELEASE.md`](docs/RELEASE.md).

## Screenshots

_None yet._ Add screenshots of Home, ticket creation, and the fullscreen
ticket here before a public release.

## Prerequisites

- **Node.js 20+** and npm
- **Rust** (stable; the crates use edition 2024). For Android builds also:
  `rustup target add aarch64-linux-android`
- **JDK 21** (for Android builds; set `JAVA_HOME`)
- **Android SDK and NDK** (for Android builds; set `ANDROID_HOME` and
  `NDK_HOME`)

Tauri desktop host libraries are only needed for `npm run tauri dev`; the
core tests and the browser UI need none of them.

## Quick start

```bash
npm ci
./scripts/check.sh          # fmt, clippy (core), core tests, tsc, Vite build
npm run tauri android build # Android build (signing: see docs/RELEASE.md)
```

`scripts/check.sh` is the host gate: it reports PASS/FAIL per stage and
does not build Android. For browser development, `npm run dev` serves the
UI on <http://localhost:1420> against the in-browser mock platform.

## Architecture

- **`core/`** — headless Rust domain logic, unit-tested on the host: bus-code
  validation and agency extraction, EAN-13 check digit, journey/`createRide`
  request builders and response parsers, route/profile types.
- **`src-tauri/`** — the thin Tauri 2 shell: native commands, backend login
  and token refresh, on-device profile/token storage, route lookups, camera
  scan, geolocation, the ticket notification/fullscreen bridge, diagnostics,
  and the generated Android project under `gen/android/`.
- **`src/`** — React + TypeScript UI (Home, add-bus wizard, create-confirm,
  ticket, diagnostics). All platform access goes through the `src/platform/`
  seam (shared types, a Tauri implementation, and a browser mock), so the UI
  runs without a device.

## Privacy & security

- Access/refresh tokens and saved profiles live **only on-device, in Rust-side
  storage** in the app-local data dir (mode `0600` where the OS supports it) —
  never in webview storage, and **never included in diagnostics exports**.
- Diagnostics journal entries and exports are **redacted** (token values are
  scrubbed) before they are stored or exported. Treat exported bundles as
  sensitive anyway and share them only when troubleshooting.
- **No analytics, no ads, no tracking.** The network is used only for login,
  route lookups, ticket approval/creation, and diagnostics probes.
- Release signing keys and passwords live outside the repo (see
  [`docs/RELEASE.md`](docs/RELEASE.md)) and must never be committed.

## Project layout

```
.
├── core/               # Headless Rust domain logic + host tests
├── scripts/
│   └── check.sh        # Host gate: fmt, clippy, core tests, tsc, Vite build
├── src/                # React + TypeScript UI
│   ├── App.tsx         # Screens: home, add-scan, add-details,
│   │                   #   create-confirm, ticket, diagnostics
│   ├── buildInfo.ts    # BUILD_STAMP shown in the footer
│   └── platform/       # Platform seam: types, Tauri impl, browser mock
├── src-tauri/          # Tauri 2 shell (Rust commands, Android bridge)
│   ├── gen/android/    # Generated Android project (created by Tauri CLI)
│   └── tauri.conf.json
├── docs/
│   ├── BUILD.md
│   └── RELEASE.md
├── index.html
├── package.json
└── vite.config.ts
```

## Status & license

In active development. Android is the primary target; the desktop shell and
browser UI exist for development.

Released under the [MIT License](LICENSE).
