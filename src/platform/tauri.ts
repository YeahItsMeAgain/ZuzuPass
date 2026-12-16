/**
 * Tauri adapter: rust commands via `invoke`, device plugins via their
 * official JS packages. Command argument keys are the Rust parameter
 * names.
 */
import {
  cancel as barcodeCancel,
  checkPermissions,
  openAppSettings,
  requestPermissions,
  scan as barcodeScan,
  Format,
} from "@tauri-apps/plugin-barcode-scanner";
import { onOpenUrl } from "@tauri-apps/plugin-deep-link";
import {
  checkPermissions as geoCheckPermissions,
  getCurrentPosition,
  requestPermissions as geoRequestPermissions,
} from "@tauri-apps/plugin-geolocation";
import { openUrl as tauriOpenUrl } from "@tauri-apps/plugin-opener";

import { errorText } from "./shared";

declare global {
  interface Window {
    ZuzuPassNative?: {
      setTicketFullscreen(on: boolean): void;
      showTicketNotification(title: string, text: string): string;
      hideTicketNotification(): void;
    };
  }
}

function nativeBridge(): Window["ZuzuPassNative"] {
  return typeof window === "undefined" ? undefined : window.ZuzuPassNative;
}
import type {
  AuthStatus,
  BusProfile,
  BusRoute,
  DestinationOverride,
  DiagEntry,
  GpsFix,
  InvokeFn,
  Operator,
  Platform,
  RunResult,
  ScanInfo,
  ActiveRideTicket,
  StoredActiveTicket,
  ValidatedPair,
} from "./types";

export function createTauriPlatform(invoke: InvokeFn): Platform {
  return {
    async validateScan(payload: string): Promise<ScanInfo> {
      return invoke<ScanInfo>("validate_scan", { payload });
    },
    async base36Encode(text: string): Promise<string> {
      return invoke<string>("base36_encode", { text });
    },
    async authStatus(): Promise<AuthStatus> {
      return invoke<AuthStatus>("auth_status");
    },
    async loginStart(): Promise<string> {
      return invoke<string>("login_start");
    },
    async loginExchange(): Promise<AuthStatus> {
      return invoke<AuthStatus>("login_exchange");
    },
    async logout(): Promise<void> {
      await invoke("logout");
    },
    async listProfiles(): Promise<BusProfile[]> {
      return invoke<BusProfile[]>("list_profiles");
    },
    async saveProfile(profile: BusProfile): Promise<BusProfile[]> {
      return invoke<BusProfile[]>("save_profile", { profile });
    },
    async deleteProfile(id: string): Promise<BusProfile[]> {
      return invoke<BusProfile[]>("delete_profile", { id });
    },
    async runProfile(
      profileId: string,
      gps: GpsFix,
      createGps: GpsFix,
      destinationOverride?: DestinationOverride,
    ): Promise<RunResult> {
      return invoke<RunResult>("run_profile", {
        profileId,
        lat: gps.lat,
        lon: gps.lon,
        createLat: createGps.lat,
        createLon: createGps.lon,
        destinationOverride: destinationOverride ?? null,
      });
    },
    async saveActiveTicket(ticket: StoredActiveTicket): Promise<void> {
      await invoke("save_active_ticket", { ticket });
    },
    async loadActiveTicket(): Promise<StoredActiveTicket | null> {
      return invoke<StoredActiveTicket | null>("load_active_ticket");
    },
    async fetchActiveRide(): Promise<ActiveRideTicket | null> {
      return invoke<ActiveRideTicket | null>("fetch_active_ride");
    },
    async clearActiveTicket(): Promise<void> {
      await invoke("clear_active_ticket");
    },
    async listOperators(): Promise<Operator[]> {
      return invoke<Operator[]>("list_operators");
    },
    async suggestBusRoutes(
      agencyId: number,
      languageCode: string,
      gps: GpsFix,
    ): Promise<BusRoute[]> {
      return invoke<BusRoute[]>("suggest_bus_routes", {
        agencyId,
        languageCode,
        lat: gps.lat,
        lon: gps.lon,
      });
    },
    async searchBusRoutes(
      text: string,
      agencyId: number,
      languageCode: string,
      gps: GpsFix,
    ): Promise<BusRoute[]> {
      return invoke<BusRoute[]>("search_bus_routes", {
        text,
        agencyId,
        languageCode,
        lat: gps.lat,
        lon: gps.lon,
      });
    },
    async getRouteStops(
      routeShortName: string,
      lineCatalogNumber: unknown,
      gps: GpsFix,
      languageCode: string,
    ): Promise<BusRoute[]> {
      return invoke<BusRoute[]>("get_route_stops", {
        routeShortName,
        lineCatalogNumber,
        lat: gps.lat,
        lon: gps.lon,
        languageCode,
      });
    },
    async validateRouteStops(
      pairs: [unknown, unknown, unknown][],
      languageCode: string,
      agencyId: number,
    ): Promise<ValidatedPair[]> {
      return invoke<ValidatedPair[]>("validate_route_stops", {
        pairs,
        languageCode,
        agencyId,
      });
    },
    async scanQr(): Promise<string> {
      try {
        // The Android scanner rejects outright until the CAMERA runtime
        // permission is granted — request it explicitly on first use.
        let state = await checkPermissions();
        if (state !== "granted") {
          state = await requestPermissions();
        }
        if (state !== "granted") {
          throw new Error(
            "camera permission not granted — allow Camera for ZuzuPass " +
              "in Android Settings → Apps → ZuzuPass → Permissions, then tap Scan again",
          );
        }
        const result = await barcodeScan({
          formats: [Format.QRCode, Format.EAN13],
        });
        if (!result.content) throw new Error("scanner returned no content");
        return result.content;
      } catch (e) {
        if (e instanceof Error && e.message.startsWith("camera permission")) throw e;
        throw new Error(`camera scan failed: ${errorText(e)}`);
      }
    },
    async cancelScan(): Promise<void> {
      try {
        await barcodeCancel();
      } catch (e) {
        throw new Error(`cancel scan failed: ${errorText(e)}`);
      }
    },
    async getGps(): Promise<GpsFix> {
      try {
        // Mirror scanQr(): check/request the runtime location permission
        // explicitly instead of failing obscurely inside getCurrentPosition.
        // checkPermissions/requestPermissions reject with "Location services
        // are disabled." when the Android Location toggle is off; that text
        // passes through the "GPS failed:" wrapper below so the UI can
        // recognise it and offer to open location settings.
        let state = await geoCheckPermissions();
        if (state.location !== "granted" && state.coarseLocation !== "granted") {
          state = await geoRequestPermissions(["location"]);
        }
        if (state.location !== "granted" && state.coarseLocation !== "granted") {
          // Thrown unwrapped (see catch) so the banner reads as one sentence.
          throw new Error(
            "location permission not granted — allow Location for ZuzuPass " +
              "in Android Settings → Apps → ZuzuPass → Permissions, then tap again",
          );
        }
        const pos = await getCurrentPosition({
          enableHighAccuracy: true,
          timeout: 15000,
          maximumAge: 0,
        });
        return { lat: pos.coords.latitude, lon: pos.coords.longitude };
      } catch (e) {
        if (
          e instanceof Error &&
          e.message.startsWith("location permission not granted")
        ) {
          throw e;
        }
        throw new Error(`GPS failed: ${errorText(e)}`);
      }
    },
    async openLocationSettings(): Promise<void> {
      try {
        try {
          // plugin-opener on Android issues a plain ACTION_VIEW intent
          // (OpenerPlugin.kt), which does not parse the "#Intent;..."
          // fragment of an intent:// URI, so this is expected to reject
          // on Android; fall back to this app's settings page below.
          await tauriOpenUrl(
            "intent://#Intent;action=android.settings.LOCATION_SOURCE_SETTINGS;end",
          );
          return;
        } catch {
          await openAppSettings();
        }
      } catch (e) {
        throw new Error(`open location settings failed: ${errorText(e)}`);
      }
    },
    async setTicketFullscreen(on: boolean): Promise<void> {
      try {
        nativeBridge()?.setTicketFullscreen(on);
      } catch {
        /* bridge unavailable (desktop/webview without the activity) */
      }
    },
    async showTicketNotification(title: string, text: string): Promise<string> {
      try {
        return nativeBridge()?.showTicketNotification(title, text) ?? "bridge-absent";
      } catch (e) {
        return `bridge-error:${errorText(e)}`;
      }
    },
    async hideTicketNotification(): Promise<void> {
      try {
        nativeBridge()?.hideTicketNotification();
      } catch {
        /* bridge unavailable */
      }
    },
    async openUrl(url: string): Promise<void> {
      try {
        await tauriOpenUrl(url);
      } catch (e) {
        throw new Error(`open browser failed: ${errorText(e)}`);
      }
    },
    async onAuthCallback(cb: () => void): Promise<() => void> {
      return onOpenUrl((urls) => {
        if (
          urls.some(
            (u) =>
              u === "zuzupass://auth-callback" ||
              u.startsWith("zuzupass://auth-callback/") ||
              u.startsWith("zuzupass://auth-callback?") ||
              u.startsWith("zuzupass://auth-callback#"),
          )
        )
          cb();
      });
    },
    async diagJournal(): Promise<DiagEntry[]> {
      return invoke<DiagEntry[]>("diag_journal");
    },
    async diagNote(kind: string, message: string): Promise<void> {
      await invoke("diag_note", { kind, message });
    },
    async diagRunProbes(gps: GpsFix): Promise<string> {
      return invoke<string>("diag_run_probes", { lat: gps.lat, lon: gps.lon });
    },
    async diagExportZip(buildStamp: string): Promise<string> {
      return invoke<string>("diag_export_zip", { buildStamp });
    },
  };
}
