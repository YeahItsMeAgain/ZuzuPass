/**
 * Assemble the platform seam from its type, Tauri and mock modules.
 * Same convention as PocketLibrary's / KF32FPV's src/platform/index.ts.
 */
import { invoke, isTauri } from "@tauri-apps/api/core";

import { createMockPlatform } from "./mock/platform";
import { createTauriPlatform } from "./tauri";
import type { InvokeFn, Platform } from "./types";

export * from "./types";
export { errorText } from "./shared";
export { createTauriPlatform };
export { createMockPlatform };

function runningInTauri(): boolean {
  if (typeof window === "undefined") return false;
  return isTauri() || "__TAURI_INTERNALS__" in window;
}

export function createPlatform(call: InvokeFn = invoke): Platform {
  if (runningInTauri()) return createTauriPlatform(call);
  // The browser mock must never silently take over a production build:
  // outside Tauri there is no safe fallback, so fail loudly instead.
  if (import.meta.env.DEV) return createMockPlatform();
  throw new Error(
    "ZuzuPass must run inside the Tauri shell (browser mock is dev-only)",
  );
}

/** The platform the app is running against. */
export const platform: Platform = createPlatform();
