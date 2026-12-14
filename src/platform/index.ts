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
  return runningInTauri() ? createTauriPlatform(call) : createMockPlatform();
}

/** The platform the app is running against. */
export const platform: Platform = createPlatform();
