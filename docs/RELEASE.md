# Release checklist — ZuzuPass

> **Release builds only.** Debug Android builds are not produced in this
> project. Use `scripts/release.sh` (runs the gate, then builds the signed
> arm64 release APK and writes `ZuzuPass-v<version>-<date>.apk` +
> `.sha256` in the project root). The script refuses `--debug` and fails
> fast when signing env vars are missing.

Work through this list in order for every release. Do not tag or publish
until every step passes.

## 1. Bump the version

- [ ] Set the new version (e.g. `1.0.18`) in **all** of: `package.json`,
      `src-tauri/tauri.conf.json`, `core/Cargo.toml`, `src-tauri/Cargo.toml`.
- [ ] Refresh the lockfiles: `npm install --package-lock-only --ignore-scripts`
      (package-lock) and let Cargo update both `Cargo.lock` files on the next
      build/check.
- [ ] Set `BUILD_STAMP` in `src/buildInfo.ts` to the git tag itself
      (`"v<version>"`) — the footer and the diagnostics ZIP name are derived
      from it, so it must match the tag exactly.
- [ ] The release tag will be `v<version>` and must match all of the above.

## 2. Pass the host gate

- [ ] From a clean install (`npm ci`), run `./scripts/check.sh` — it must
      report PASS for every stage: Rust fmt, clippy (`core/`, `-D warnings`),
      Rust core tests, TypeScript, and the Vite production build.
      `check.sh` does not build Android; the next steps do.

## 3. Signing material (outside the repo)

Release signing is environment-driven; no secret lives in the repo.

- [ ] Keep the release keystore **outside the repository** and backed up
      securely by the owner. Losing it means losing the release identity.
- [ ] Create/refresh the env file (outside the repo, owner-only access):

      `~/.config/zuzupass/release.env`

      with at least:

      ```bash
      export ZUZUPASS_KEYSTORE=/absolute/path/to/release.keystore
      export ZUZUPASS_KEYSTORE_PASS=...
      export ZUZUPASS_KEY_ALIAS=...
      export JAVA_HOME=/path/to/jdk-21
      export ANDROID_HOME=/path/to/android-sdk
      export NDK_HOME=/path/to/android-sdk/ndk/<version>
      ```

- [ ] Never commit the keystore, the env file, or any password (see
      "Never commit" below).

## 4. Build the release APK

- [ ] Build through `scripts/release.sh` (it sources
      `~/.config/zuzupass/release.env` when present, runs the host gate, and
      fails fast naming any missing signing variable):

      ```bash
      ./scripts/release.sh
      APK=ZuzuPass-v<version>-<date>.apk
      ```

      The signed APK and its `.sha256` sidecar land in the project root.

## 5. Verify the APK

- [ ] Verify the signature and confirm the signer certificate is the
      expected release certificate (SHA-256
      `3f9d7e260f2d55821cafda69427f09407943ad001b3eb410e4bcd88976300f96`):

      ```bash
      java -jar "$ANDROID_HOME"/build-tools/*/lib/apksigner.jar \
        verify --print-certs "$APK"
      ```

- [ ] Record the checksum and keep it with the release artifacts:

      ```bash
      sha256sum "$APK" | tee "${APK}.sha256"
      ```

- [ ] Smoke-test on a real device: install the APK, confirm the footer
      `BUILD_STAMP` matches `src/buildInfo.ts`, log in, and create a ticket
      from a saved bus through to the fullscreen QR.

## 6. Tag and publish

- [ ] Review `git status --short` — only the version/stamp bumps should be
      staged (see "Never commit" below).
- [ ] Commit the version bump, then tag (annotated) and push:

      ```bash
      git tag -a v<version> -m "ZuzuPass v<version>"
      git push origin main
      git push origin v<version>
      ```

- [ ] Create a GitHub Release for tag `v<version>` titled with the version:
      summarize the changes and known issues, and attach the verified APK
      and its `.sha256` file. Write the notes to a file and pass
      `--notes-file <path>` — `gh release create --notes "..."` does not
      interpret `\n` escapes and would publish literal `\n` text.
- [ ] Re-download the assets from the published Release and re-check the
      SHA-256 against the published checksum before announcing it.

## Never commit

- The release keystore (`*.keystore`, `*.jks`) or `keystore.properties` /
  `key.properties`
- `~/.config/zuzupass/release.env`, any other `.env` file, or any
  password/token value
- On-device app data, including stored tokens/profiles (`tokens.json`,
  `profiles.json`, `active_ticket.json`) and diagnostics exports
  (`ZuzuPass-diagnostics-*.zip`)
- Built APKs/AABs (`*.apk`, `*.aab`) — these are gitignored; distribute
  them only as GitHub Release assets
