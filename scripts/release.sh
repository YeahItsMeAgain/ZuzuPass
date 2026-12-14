#!/usr/bin/env bash
# ZuzuPass release build — RELEASE ONLY (no debug builds, by policy).
#
# Runs the host gate, then builds the signed arm64 release APK and
# copies it to the project root as ZuzuPass-v<version>-<date>.apk
# (gitignored) with a .sha256 sidecar. Signing env is loaded from
# ~/.config/zuzupass/release.env when not already exported; the
# keystore itself lives outside the repo. Any --debug argument is
# refused outright.
set -euo pipefail

cd "$(dirname "$0")/.." || exit 1

case " $* " in
  *" --debug "*)
    echo "release.sh: debug builds are not allowed in this project (release-only policy)" >&2
    exit 1
    ;;
esac

if [ -z "${ZUZUPASS_KEYSTORE:-}" ] && [ -f "$HOME/.config/zuzupass/release.env" ]; then
  set -a
  # shellcheck disable=SC1091
  . "$HOME/.config/zuzupass/release.env"
  set +a
fi
for var in ZUZUPASS_KEYSTORE ZUZUPASS_KEYSTORE_PASS ZUZUPASS_KEY_ALIAS; do
  if [ -z "${!var:-}" ]; then
    echo "release.sh: $var is not set (see docs/RELEASE.md)" >&2
    exit 1
  fi
done

export JAVA_HOME="${JAVA_HOME:-$HOME/tools/jdk-21}"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [ -z "${NDK_HOME:-}" ]; then
  NDK_HOME="$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)"
  export NDK_HOME
fi
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"

VERSION="$(python3 -c "import json; print(json.load(open('package.json'))['version'])")"
STAMP="$(date +%Y%m%d)"
OUT="ZuzuPass-v${VERSION}-${STAMP}.apk"

./scripts/check.sh

npm run tauri android build -- --apk --target aarch64

SRC="src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk"
cp "$SRC" "$OUT"
sha256sum "$OUT" | tee "$OUT.sha256"

echo
echo "Release APK: $OUT"
BT="$(ls -d "$ANDROID_HOME"/build-tools/* 2>/dev/null | sort -V | tail -1)"
if [ -n "$BT" ]; then
  "$JAVA_HOME/bin/java" -jar "$BT/lib/apksigner.jar" verify --print-certs "$OUT" \
    | grep -i "SHA-256" | head -1 || true
fi
