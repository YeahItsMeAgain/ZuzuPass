/**
 * Shared helpers for the platform adapters. The scan predicate and the
 * base36 encoder here mirror `core/src/scan.rs` / `core/src/base36.rs`
 * (golden vectors in the zuzu notebook: F-004, F-007, F-010, F-015) so
 * the browser mock behaves exactly like the Rust core. The Rust core
 * stays the source of truth — its `cargo test` is the gate.
 */

export function errorText(err: unknown): string {
  if (err instanceof Error) return err.message || err.name || String(err);
  if (typeof err === "string") return err || "unknown error";
  if (err && typeof err === "object") {
    // Tauri plugin / IPC rejections arrive as plain objects; String(obj)
    // would show "[object Object]" — extract readable fields + dump JSON.
    const rec = err as Record<string, unknown>;
    const parts: string[] = [];
    for (const key of ["message", "error", "code", "status"]) {
      const v = rec[key];
      if (typeof v === "string" && v.length > 0 && !parts.includes(v)) parts.push(v);
      else if (typeof v === "number") parts.push(String(v));
    }
    try {
      const json = JSON.stringify(err);
      if (json && json !== "{}" && json !== "null") parts.push(json);
    } catch {
      // circular structure etc. — fall through to the extracted fields
    }
    return parts.join(" · ") || "unknown error";
  }
  return String(err);
}

/**
 * Local scan rules (F-004), throw-on-invalid twin of
 * `zuzu_core::validate_scan`: digits only, length 1..=101, agency is
 * `Number(payload.slice(-3))`. The known-operator lookup is *not*
 * mirrored here — it belongs to the lookup layer, not the mock either.
 */
export function validateScanLocal(payload: string): {
  payload: string;
  agencyCode: number;
  length: number;
} {
  if (payload.length === 0) throw new Error("empty scan");
  for (let i = 0; i < payload.length; i++) {
    const ch = payload[i];
    if (ch < "0" || ch > "9") {
      throw new Error(`non-digit character ${JSON.stringify(ch)} at index ${i}`);
    }
  }
  if (payload.length > 101) {
    throw new Error(`scan length ${payload.length} exceeds 101`);
  }
  return {
    payload,
    agencyCode: Number(payload.slice(-3)),
    length: payload.length,
  };
}

const BASE36_ALPHABET = "0123456789abcdefghijklmnopqrstuvwxyz";

/**
 * base-x encode over the UTF-8 bytes of `text` — the TS twin of
 * `zuzu_core::base36_encode_str` (F-007). Leading zero bytes become
 * leading `'0'` characters.
 */
export function base36EncodeText(text: string): string {
  const data = new TextEncoder().encode(text);
  if (data.length === 0) return "";
  let leadingZeros = 0;
  while (leadingZeros < data.length && data[leadingZeros] === 0) leadingZeros++;

  const digits: number[] = [0];
  for (const byte of data) {
    let carry = byte;
    for (let i = 0; i < digits.length; i++) {
      carry += digits[i] << 8;
      digits[i] = carry % 36;
      carry = Math.floor(carry / 36);
    }
    while (carry > 0) {
      digits.push(carry % 36);
      carry = Math.floor(carry / 36);
    }
  }
  const converted = digits
    .slice()
    .reverse()
    .map((d) => BASE36_ALPHABET[d])
    .join("")
    .replace(/^0+/, "");
  return "0".repeat(leadingZeros) + converted;
}
