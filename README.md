<p align="center">
  <img src="assets/logos/logo4-bus-side-qr.png" alt="ZuzuPass logo — a green bus with a QR code in its window" width="160">
</p>

<h1 align="center">ZuzuPass</h1>

<p align="center">
  <strong>Save your buses once. Turn a fresh scan into a server-issued ticket QR.</strong><br>
  A personal Android companion for the IDF ZUZU bus network — no device
  location, no fake-GPS apps, no ads or tracking.
</p>

<p align="center">
  <a href="https://github.com/YeahItsMeAgain/ZuzuPass/releases">Download the APK</a>
  ·
  <a href="#features">Features</a>
  ·
  <a href="#how-it-works">How it works</a>
  ·
  <a href="#quick-start">Build from source</a>
  ·
  <a href="#privacy--security">Privacy</a>
</p>

## Screenshots

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/home.png" alt="Home screen with a saved Line 575 bus and a Create ticket button" width="220"><br>
      <sub><strong>Saved buses</strong> — one tap to create a ticket</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/route-picker.png" alt="Route picker searching 575 and showing both directions" width="220"><br>
      <sub><strong>Both directions</strong> — search finds the way there and back</sub>
    </td>
  </tr>
  <tr>
    <td align="center">
      <img src="docs/screenshots/create-confirm.png" alt="Create ticket confirmation with a per-ride destination override" width="220"><br>
      <sub><strong>Confirm</strong> — destination defaults to the last stop</sub>
    </td>
    <td align="center">
      <img src="docs/screenshots/ticket.png" alt="Fullscreen ticket screen showing only the QR code" width="220"><br>
      <sub><strong>Ticket</strong> — fullscreen, QR only</sub>
    </td>
  </tr>
</table>

<sub>Screenshots are from the in-browser mock UI; line names and ticket data are samples.</sub>

## Features

- **Save your regular buses once** — by scanning the validator QR/barcode with
  the camera, importing a photo of the code, or pasting the code. Pick the
  route (both directions) and stops once; profiles are stored on-device and
  available offline.
- **One-tap tickets** — pick a saved bus, confirm, and ZuzuPass requests a
  fresh server approval and calls `createRide`. The server-issued ticket QR
  is shown fullscreen (immersive, screen kept awake) — nothing else on the
  ticket screen but the code.
- **No device location in the daily flow** — approval and `createRide` use
  the saved first-stop coordinates from the bus profile. A manual location
  for a single ride is available under Advanced, as an escape hatch.
- **Persistent ticket notification** — an ongoing notification stays up while
  the ticket is active: tap it to reopen the ticket fullscreen, or use its
  small **Close** action to discard the ticket.
- **Survives restarts** — the active ticket is persisted on-device and
  restored (with its notification) after the app is killed; it can also be
  recovered from the server if found first.
- **Per-ride destination** — defaults to your saved destination, overridable
  for a single ride at confirmation time.
- **On-device diagnostics** — view the journal (newest first), run server
  probes, copy the log, or export a single redacted ZIP bundle named after
  the release tag (`ZuzuPass-diagnostics-vX.Y.Z.zip`).

## How it works

1. **Save your buses.** Add a bus from its validator code (camera scan, photo
   import, or paste). Choose the route and direction, boarding stop, and
   destination.
2. **Create a ticket.** Pick a saved bus just before boarding and confirm.
   ZuzuPass logins go through your own IDF account in the system browser;
   tokens stay in Rust-side storage, never in the webview (see
  [Privacy](#privacy--security)).
3. **Show the ticket.** The fresh server-issued QR appears fullscreen. The
   remaining validity counts down on Home, and the ongoing notification
   keeps the ticket one tap away until it expires or you close it.

ZuzuPass never constructs ticket codes itself — the QR payload always comes
verbatim from the server's `createRide` response, exactly like the official
app renders it.

## Download

Grab the latest signed arm64 APK from
[GitHub Releases](https://github.com/YeahItsMeAgain/ZuzuPass/releases) and
sideload it. All releases are signed with the same key, so updates install
in place over previous versions. The footer of the app shows the release
tag (e.g. `ZuzuPass · v1.0.18`) so you always know which build you're on.

## Quick start

Prerequisites:

- **Node.js 20 or >= 22** and npm
- **Rust >= 1.85** (the crates use edition 2024). For Android builds also:
  `rustup target add aarch64-linux-android`
- **JDK 21** (for Android builds; set `JAVA_HOME`)
- **Android SDK (platform 37) and NDK** (for Android builds; set
  `ANDROID_HOME` and `NDK_HOME`)

```bash
npm ci
./scripts/check.sh      # host gate: fmt, clippy (core), core tests, tsc, Vite build
./scripts/release.sh    # signed arm64 release APK -> ZuzuPass-v<version>-<date>.apk
```

`scripts/check.sh` reports PASS/FAIL per stage and builds no Android.
`scripts/release.sh` is the only sanctioned release path (release-only
policy — debug builds are refused): it runs the gate, builds the signed APK,
and writes a `.sha256` sidecar. Signing environment is documented in
[`docs/RELEASE.md`](docs/RELEASE.md); build details in
[`docs/BUILD.md`](docs/BUILD.md).

For browser development, `npm run dev` serves the UI on
<http://localhost:1420> against the in-browser mock platform — no device or
account needed.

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
  never in webview storage, and **never included in diagnostics exports**
  (the export ZIP does contain `profiles.json` — your saved bus data, no
  tokens).
- Diagnostics journal entries and exports are **redacted**: token values,
  ticket QR payloads, login tickets, and CSRF values are scrubbed when
  journaled and again at export. Treat exported bundles as sensitive
  anyway and share them only when troubleshooting.
- **No analytics, no ads, no tracking.** The network is used only for login,
  route lookups, ticket approval/creation, and diagnostics probes.
- Release signing keys and passwords live outside the repo (see
  [`docs/RELEASE.md`](docs/RELEASE.md)) and must never be committed.

## Project layout

```
.
├── assets/
│   └── logos/            # Logo concepts; #4 is the shipped launcher icon
├── core/                 # Headless Rust domain logic + host tests
├── docs/
│   ├── BUILD.md
│   ├── RELEASE.md
│   ├── THIRD_PARTY.md
│   └── screenshots/      # README screenshots (browser mock)
├── scripts/
│   ├── check.sh          # Host gate: fmt, clippy, core tests, tsc, Vite build
│   └── release.sh        # Signed release APK (release-only)
├── src/                  # React + TypeScript UI
│   ├── App.tsx           # Screens: home, add-scan, add-details,
│   │                     #   create-confirm, ticket, diagnostics
│   ├── buildInfo.ts      # BUILD_STAMP (git release tag) shown in the footer
│   └── platform/         # Platform seam: types, Tauri impl, browser mock
├── src-tauri/            # Tauri 2 shell (Rust commands, Android bridge)
│   ├── src/
│   │   ├── lib.rs        # Builder + command handler registration
│   │   ├── state.rs      # AppState + diagnostics journal
│   │   ├── http.rs       # Backend client (auth refresh, CSRF, authed calls)
│   │   ├── storage.rs    # On-device JSON persistence (tokens/profiles)
│   │   ├── diag.rs       # Log redaction + ZIP purge helpers
│   │   ├── util.rs       # Haversine + epoch helpers
│   │   └── commands/     # auth / profiles / routes / diag / tickets
│   ├── gen/android/      # Generated Android project (created by Tauri CLI)
│   └── tauri.conf.json
├── index.html
├── package.json
└── vite.config.ts
```

## Status & license

In active development. Android is the primary target; the desktop shell and
browser UI exist for development.

Released under the [MIT License](LICENSE). Third-party notices:
[docs/THIRD_PARTY.md](docs/THIRD_PARTY.md).
