#!/usr/bin/env bash
# The one gate for host builds (Android build is opt-in, see docs/BUILD.md).
# Mirrors KF32FPV's gate stages, but reports PASS/FAIL per stage and
# keeps going so one run shows every failure.
cd "$(dirname "$0")/.." || exit 1

failures=0

run_stage() {
  local label="$1"
  shift
  echo "== $label =="
  if "$@"; then
    echo "PASS: $label"
  else
    echo "FAIL: $label"
    failures=$((failures + 1))
  fi
  echo
}

run_stage "Rust fmt" \
  bash -c 'cargo fmt --manifest-path core/Cargo.toml --check && cargo fmt --manifest-path src-tauri/Cargo.toml --check'

run_stage "Rust clippy (core)" \
  cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings

run_stage "Rust core tests" \
  cargo test --manifest-path core/Cargo.toml

if [ -x ./node_modules/.bin/tsc ]; then
  run_stage "TypeScript" ./node_modules/.bin/tsc --noEmit
else
  echo "== TypeScript =="
  echo "FAIL: TypeScript (node_modules missing — run: npm install)"
  failures=$((failures + 1))
  echo
fi

run_stage "Frontend build" npm run build

echo "== Android (opt-in, not run) =="
echo "SKIP: Android build — see docs/BUILD.md"
echo

if [ "$failures" -ne 0 ]; then
  echo "check: FAIL ($failures stage(s) failed)"
  exit 1
fi
echo "check: OK"
