# Third-party notices

ZuzuPass links/loads the following third-party software. Full license
texts ship with the respective packages in `node_modules/`.

| Component | License | Use |
|---|---|---|
| Tauri 2, React, Vite, jsQR, qrcode | MIT / Apache-2.0 (see node_modules) | App framework and UI |
| heic-to (libheif WASM build) | LGPL-3.0 | On-device HEIC/HEIF photo transcoding for QR import, loaded lazily only when a HEIC photo is picked |
| Rust crates (reqwest, serde, tokio, …) | MIT / Apache-2.0 (see Cargo.lock) | Native shell and core |
