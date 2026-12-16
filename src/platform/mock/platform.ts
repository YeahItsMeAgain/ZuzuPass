/**
 * Browser mock: deterministic stand-ins so `npm run dev` works with
 * no Tauri shell. Network-shaped methods return clearly-marked mock
 * data and never contact a server. Scan/base36 mirror `zuzu_core`.
 */
import { base36EncodeText, validateScanLocal } from "../shared";
import type {
  AuthStatus,
  BusProfile,
  BusRoute,
  BusStop,
  DestinationOverride,
  DiagEntry,
  Operator,
  Platform,
  RunResult,
  ScanInfo,
  ActiveRideTicket,
  StoredActiveTicket,
  ValidatedPair,
} from "../types";

const SAMPLE_PAYLOAD = "10106952600300000002015";

// Deterministic picker fixtures shaped like the live wire data
// (diag4): numeric route/stop ids, string lat/lon + catalog numbers
// in the raw fixture, parsed to the DTO numbers the Rust commands
// return. Two routes: line "8" via Glilot, plus a "575"-style route
// whose last stop is the terminus.
interface RawStop {
  description: string;
  id: number;
  lat: string;
  lon: string;
  stopCode: number;
}
interface RawRoute {
  agencyId: number;
  departureStation: string;
  destinationStation: string;
  lineCatalogNumber: string;
  lineDirection: number;
  nearestStop: RawStop;
  routeId: number;
  routeShortName: string;
  stops: RawStop[];
}

const GLILOT: RawStop = {
  description: "צומת גלילות/בסיס צבאי",
  id: 44420,
  lat: "32.14308",
  lon: "34.818637",
  stopCode: 20650,
};

const RAW_ROUTES: RawRoute[] = [
  {
    agencyId: 15,
    departureStation: "סינמה סיטי",
    destinationStation: "מסוף קדמה",
    lineCatalogNumber: "73008",
    lineDirection: 2,
    nearestStop: GLILOT,
    routeId: 29095,
    routeShortName: "8",
    stops: [
      {
        description: "סינמה סיטי",
        id: 14594,
        lat: "32.146239",
        lon: "34.808045",
        stopCode: 28626,
      },
      GLILOT,
      {
        description: "עיריית רמת השרון",
        id: 14224,
        lat: "32.144412",
        lon: "34.84288",
        stopCode: 26830,
      },
      {
        description: "מסוף קדמה",
        id: 14256,
        lat: "32.129639",
        lon: "34.860132",
        stopCode: 26863,
      },
    ],
  },
  {
    agencyId: 15,
    departureStation: "תחנה מרכזית כפר סבא",
    destinationStation: "מסוף שכונה ירוקה",
    lineCatalogNumber: "14248",
    lineDirection: 1,
    nearestStop: GLILOT,
    routeId: 15107,
    routeShortName: "575",
    stops: [
      {
        description: "תחנה מרכזית כפר סבא",
        id: 37525,
        lat: "32.055908",
        lon: "34.779085",
        stopCode: 21256,
      },
      GLILOT,
      {
        description: "צומת הראשונים",
        id: 29461,
        lat: "32.138581",
        lon: "34.835513",
        stopCode: 20303,
      },
      {
        description: "מסוף שכונה ירוקה",
        id: 42035,
        lat: "32.200307",
        lon: "34.891094",
        stopCode: 26863,
      },
    ],
  },
  {
    agencyId: 15,
    departureStation: "מסוף שכונה ירוקה",
    destinationStation: "תחנה מרכזית כפר סבא",
    lineCatalogNumber: "14248",
    lineDirection: 2,
    nearestStop: GLILOT,
    routeId: 15108,
    routeShortName: "575",
    stops: [
      {
        description: "מסוף שכונה ירוקה",
        id: 42035,
        lat: "32.200307",
        lon: "34.891094",
        stopCode: 26863,
      },
      {
        description: "צומת הראשונים",
        id: 29461,
        lat: "32.138581",
        lon: "34.835513",
        stopCode: 20303,
      },
      GLILOT,
      {
        description: "תחנה מרכזית כפר סבא",
        id: 37525,
        lat: "32.055908",
        lon: "34.779085",
        stopCode: 21256,
      },
    ],
  },
];

function toStop(raw: RawStop): BusStop {
  return {
    id: raw.id,
    description: raw.description,
    lat: Number(raw.lat),
    lon: Number(raw.lon),
    stopCode: raw.stopCode,
  };
}

function toRoute(raw: RawRoute): BusRoute {
  return {
    routeId: raw.routeId,
    routeShortName: raw.routeShortName,
    lineCatalogNumber: raw.lineCatalogNumber,
    lineDirection: raw.lineDirection,
    agencyId: raw.agencyId,
    departureStation: raw.departureStation,
    destinationStation: raw.destinationStation,
    nearestStop: toStop(raw.nearestStop),
    stops: raw.stops.map(toStop),
  };
}

function sameId(a: unknown, b: unknown): boolean {
  return a !== undefined && a !== null && b !== undefined && b !== null && String(a) === String(b);
}

export function createMockPlatform(): Platform {
  let profiles: BusProfile[] = [];
  let loggedIn = false;
  return {
    async validateScan(payload: string): Promise<ScanInfo> {
      return validateScanLocal(payload);
    },
    async base36Encode(text: string): Promise<string> {
      return base36EncodeText(text);
    },
    async authStatus(): Promise<AuthStatus> {
      return { loggedIn, uuid: loggedIn ? "mock-uuid" : "", hasPendingTicket: false };
    },
    async loginStart(): Promise<string> {
      return "https://example.invalid/mock-login";
    },
    async loginExchange(): Promise<AuthStatus> {
      loggedIn = true;
      return { loggedIn, uuid: "mock-uuid", hasPendingTicket: false };
    },
    async logout(): Promise<void> {
      loggedIn = false;
    },
    async listProfiles(): Promise<BusProfile[]> {
      return profiles;
    },
    async saveProfile(profile: BusProfile): Promise<BusProfile[]> {
      profiles = [...profiles.filter((p) => p.id !== profile.id), profile];
      return profiles;
    },
    async deleteProfile(id: string): Promise<BusProfile[]> {
      profiles = profiles.filter((p) => p.id !== id);
      return profiles;
    },
    async runProfile(
      profileId: string,
      _gps?: unknown,
      _createGps?: unknown,
      destinationOverride?: DestinationOverride,
    ): Promise<RunResult> {
      const profile = profiles.find((p) => p.id === profileId);
      const approval = {
        replyId: "mock-reply",
        messageId: "mock-message",
        journeyAccessPointNumber: profile?.payload ?? SAMPLE_PAYLOAD,
        anotherRequestIsNeeded: false,
      };
      return {
        approval,
        createRideRequest: {
          mock: true,
          routeId: profile?.routeId,
          departureStopId: profile?.departureStopId,
          destinationStopId: destinationOverride?.id ?? profile?.destinationStopId,
          destinationOverride: destinationOverride ?? null,
        },
        ticket: {
          journeyQr: "MOCKQR01",
          timeLeftForActiveRide: 3600,
          date: new Date().toISOString(),
        },
        approvalRaw: { mock: true, approval },
        createRaw: { mock: true },
      };
    },
    // localStorage stands in for Rust app-private storage so mock
    // restart-persistence survives page reloads in browser testing.
    async saveActiveTicket(ticket: StoredActiveTicket): Promise<void> {
      try {
        window.localStorage.setItem("mock-active-ticket", JSON.stringify(ticket));
      } catch {
        /* storage unavailable */
      }
    },
    async loadActiveTicket(): Promise<StoredActiveTicket | null> {
      try {
        const raw = window.localStorage.getItem("mock-active-ticket");
        return raw ? (JSON.parse(raw) as StoredActiveTicket) : null;
      } catch {
        return null;
      }
    },
    async fetchActiveRide(): Promise<ActiveRideTicket | null> {
      // No server in the mock; local persistence covers restart tests.
      return null;
    },
    async clearActiveTicket(): Promise<void> {
      try {
        window.localStorage.removeItem("mock-active-ticket");
      } catch {
        /* storage unavailable */
      }
    },
    async listOperators(): Promise<Operator[]> {
      return [
        { code: 15, displayName: "אגד (mock)", name: "אגד" },
        { code: 3, displayName: "דן (mock)", name: "דן" },
      ];
    },
    async suggestBusRoutes(): Promise<BusRoute[]> {
      return RAW_ROUTES.map(toRoute);
    },
    async searchBusRoutes(text: string): Promise<BusRoute[]> {
      // The platform API takes raw text; base36 happens Rust-side in
      // the real adapter, so the mock simply filters on the text.
      const needle = text.trim().toLowerCase();
      if (!needle) return RAW_ROUTES.map(toRoute);
      return RAW_ROUTES.filter(
        (r) =>
          r.routeShortName.toLowerCase().includes(needle) ||
          r.departureStation.toLowerCase().includes(needle) ||
          r.destinationStation.toLowerCase().includes(needle),
      ).map(toRoute);
    },
    async getRouteStops(
      routeShortName: string,
      lineCatalogNumber: unknown,
    ): Promise<BusRoute[]> {
      const raw =
        RAW_ROUTES.find(
          (r) =>
            r.routeShortName === routeShortName &&
            (lineCatalogNumber === undefined ||
              sameId(r.lineCatalogNumber, lineCatalogNumber)),
        ) ??
        RAW_ROUTES.find((r) => r.routeShortName === routeShortName) ??
        RAW_ROUTES[0];
      const variants = RAW_ROUTES.filter(
        (r) =>
          r.routeShortName === raw.routeShortName &&
          sameId(r.lineCatalogNumber, raw.lineCatalogNumber),
      );
      return (variants.length > 0 ? variants : [raw]).map(toRoute);
    },
    async validateRouteStops(
      pairs: [unknown, unknown, unknown][],
    ): Promise<ValidatedPair[]> {
      return pairs.map(([routeId, depId, destId]) => {
        const raw =
          RAW_ROUTES.find((r) => sameId(r.routeId, routeId)) ?? RAW_ROUTES[0];
        const route = toRoute(raw);
        const departureStation =
          route.stops.find((s) => sameId(s.id, depId)) ?? route.stops[0];
        const destinationStation =
          route.stops.find((s) => sameId(s.id, destId)) ??
          route.stops[route.stops.length - 1];
        return { departureStation, destinationStation, route };
      });
    },
    async scanQr(): Promise<string> {
      return SAMPLE_PAYLOAD;
    },
    async cancelScan(): Promise<void> {},
    async openLocationSettings(): Promise<void> {},
    async getGps() {
      // Generic sample fix for browser testing (no device GPS here).
      return { lat: 32.0853, lon: 34.7818 };
    },
    async setTicketFullscreen(): Promise<void> {},
    async showTicketNotification(): Promise<string> {
      return "mock";
    },
    async hideTicketNotification(): Promise<void> {},
    async openUrl(url: string): Promise<void> {
      window.open(url, "_blank");
    },
    async onAuthCallback(): Promise<() => void> {
      return () => {};
    },
    async diagJournal(): Promise<DiagEntry[]> {
      return [
        {
          ts: Math.floor(Date.now() / 1000) - 60,
          kind: "app",
          message: "mock diagnostics journal entry (browser mock)",
        },
        {
          ts: Math.floor(Date.now() / 1000),
          kind: "probe",
          message: "mock probes not run (browser mock, no network)",
        },
      ];
    },
    async diagNote(): Promise<void> {},
    async diagRunProbes(): Promise<string> {
      return loggedIn
        ? "mock probes: getAllOperators skipped (browser mock)"
        : "mock probes (not logged in): getAllOperators skipped; getJourneyAccessPoint skipped; routes skipped";
    },
    async diagExportZip(): Promise<string> {
      return "mock-diagnostics.zip (browser mock)";
    },
  };
}
