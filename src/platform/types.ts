/**
 * The platform seam contract — the only place UI talks to native.
 * Mirrors PocketLibrary / KF32FPV: types here, Tauri adapter in
 * `tauri.ts`, browser mock in `mock/`.
 *
 * Wire shapes mirror the Rust commands in `src-tauri/src/lib.rs`
 * (camelCase); keep them in sync with `zuzu_core`.
 */

export type InvokeFn = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

/** Mirrors `zuzu_core::ScanInfo` (camelCase on the wire). */
export interface ScanInfo {
  payload: string;
  agencyCode: number;
  length: number;
}

export interface BusProfile {
  id: string;
  label: string;
  payload: string;
  boardingPointName: string;
  destinationName: string;
  destinationLat: number;
  destinationLon: number;
  /** Raw picker ids: numbers from the server, strings in legacy profiles. */
  routeId?: unknown;
  departureStopId?: unknown;
  destinationStopId?: unknown;
  routeShortName?: string;
  lineCatalogNumber?: unknown;
  lineDirection?: unknown;
  departureStopName?: string;
  boardingLat?: number;
  boardingLon?: number;
  manualBoardingPoint?: string;
  manualSrcGps?: GpsFix;
}

/** Mirrors `zuzu_core::BusStop` (lat/lon parsed to numbers in Rust). */
export interface BusStop {
  id: unknown;
  description: string;
  lat: number;
  lon: number;
  stopCode?: unknown;
}

/** Mirrors `zuzu_core::BusRoute`; id-like fields stay raw (`unknown`). */
export interface BusRoute {
  routeId: unknown;
  routeShortName: string;
  lineCatalogNumber: unknown;
  lineDirection: unknown;
  agencyId?: unknown;
  departureStation?: string;
  destinationStation?: string;
  nearestStop?: BusStop;
  stops: BusStop[];
}

/** Mirrors `zuzu_core::Operator`. */
export interface Operator {
  code: unknown;
  displayName: string;
  name?: string;
}

/** Mirrors `zuzu_core::ValidatedPair` (validated endpoint entry). */
export interface ValidatedPair {
  departureStation: BusStop;
  destinationStation: BusStop;
  route: BusRoute;
}

/** Per-ride destination override passed to `runProfile`. */
export interface DestinationOverride {
  id: unknown;
  description: string;
  lat: number;
  lon: number;
}

export interface AuthStatus {
  loggedIn: boolean;
  uuid: string;
  hasPendingTicket: boolean;
}

export interface TicketInfo {
  journeyQr: string;
  timeLeftForActiveRide?: unknown;
  date?: string;
  /** True expiry instant (epoch ms). Server `date` is the ride
   * creation time, NOT expiry — always derive expiry from this. */
  expiryMs?: number;
}

export interface RunResult {
  approval: {
    replyId: string;
    messageId: string;
    journeyAccessPointNumber: string;
    anotherRequestIsNeeded: boolean;
  };
  createRideRequest: unknown;
  ticket: TicketInfo;
  approvalRaw: unknown;
  createRaw: unknown;
}

/** Active issued ticket persisted on-device so the QR survives
 * app restarts for the ride's validity window. */
export interface StoredActiveTicket {
  profile: BusProfile;
  journeyQr: string;
  timeLeftForActiveRide?: unknown;
  date?: string;
  createdAt: number;
  expiryMs?: number;
}

/** Active ride recovered from rides/lastActiveRide (mirrors
 * zuzu_core::ActiveRideTicket camelCase). */
export interface ActiveRideTicket {
  journeyQr: string;
  timeLeftForActiveRide?: unknown;
  date?: string;
  boardingPointName: string;
  boardingLat?: number;
  boardingLon?: number;
  destinationName: string;
  destinationLat?: number;
  destinationLon?: number;
  routeShortName?: string;
}

export interface GpsFix {
  lat: number;
  lon: number;
}

/** One on-device diagnostics journal entry (tokens are never included). */
export interface DiagEntry {
  ts: number;
  kind: string;
  message: string;
}

/**
 * The whole native surface: local scan rules (F-004), base36 (F-007),
 * backend login (F-012), profile persistence, the ride flow
 * (F-005/F-007/F-008), camera scan and GPS. Methods reject with an
 * `Error` whose message is safe to show.
 */
export interface Platform {
  validateScan(payload: string): Promise<ScanInfo>;
  base36Encode(text: string): Promise<string>;
  authStatus(): Promise<AuthStatus>;
  /** Returns the IDF login URL to open in the system browser. */
  loginStart(): Promise<string>;
  /** Exchange the stored login ticket for access+refresh tokens. */
  loginExchange(): Promise<AuthStatus>;
  logout(): Promise<void>;
  listProfiles(): Promise<BusProfile[]>;
  saveProfile(profile: BusProfile): Promise<BusProfile[]>;
  deleteProfile(id: string): Promise<BusProfile[]>;
  /** Fresh approval + createRide for a saved profile. `gps` is the
   * approval (scan-time analogue) fix; `createGps` is fetched fresh
   * at dispatch (summary-live analogue, fn18336 env10). */
  runProfile(
    profileId: string,
    gps: GpsFix,
    createGps: GpsFix,
    destinationOverride?: DestinationOverride,
  ): Promise<RunResult>;
  /** Persist/clear the active ticket (survives restarts). */
  saveActiveTicket(ticket: StoredActiveTicket): Promise<void>;
  loadActiveTicket(): Promise<StoredActiveTicket | null>;
  clearActiveTicket(): Promise<void>;
  /** Server-side active ride recovery (null when none/expired or
   * the payload carries no journeyQr). */
  fetchActiveRide(): Promise<ActiveRideTicket | null>;
  /** PublicTransportOperator list (picker agencies). */
  listOperators(): Promise<Operator[]>;
  /** Nearby routes for an agency at a GPS fix (official picker lead-in). */
  suggestBusRoutes(
    agencyId: number,
    languageCode: string,
    gps: GpsFix,
  ): Promise<BusRoute[]>;
  /** Text search; the wire text is base36-encoded Rust-side. */
  searchBusRoutes(
    text: string,
    agencyId: number,
    languageCode: string,
    gps: GpsFix,
  ): Promise<BusRoute[]>;
  /** Ordered stops for a route (shapes dropped Rust-side). */
  getRouteStops(
    routeShortName: string,
    lineCatalogNumber: unknown,
    gps: GpsFix,
    languageCode: string,
  ): Promise<BusRoute[]>;
  /** Validate (routeId, departureStopId, destinationStopId) triples. */
  validateRouteStops(
    pairs: [unknown, unknown, unknown][],
    languageCode: string,
    agencyId: number,
  ): Promise<ValidatedPair[]>;
  /** Scan a QR/EAN-13 code with the camera; returns the first decoded text. */
  scanQr(): Promise<string>;
  /** Cancel an in-progress camera scan (hardware-back during scan). */
  cancelScan(): Promise<void>;
  getGps(): Promise<GpsFix>;
  /** Ticket presentation: immersive fullscreen + max brightness
   * (native MainActivity bridge; no-op in the browser mock). */
  setTicketFullscreen(on: boolean): Promise<void>;
  /** Ongoing ticket notification (tap opens the ticket fullscreen,
   * "Close ticket" action discards it via a window event). */
  showTicketNotification(title: string, text: string): Promise<string>;
  hideTicketNotification(): Promise<void>;
  /** Open Android location settings so the user can turn Location on. */
  openLocationSettings(): Promise<void>;
  openUrl(url: string): Promise<void>;
  /** Fires when the OS delivers our zuzupass:// callback. */
  onAuthCallback(cb: () => void): Promise<() => void>;
  /** On-device diagnostics journal (API calls + UI notes, tokens redacted). */
  diagJournal(): Promise<DiagEntry[]>;
  /** Append a frontend event (scan/gps/login/ticket) to the journal. */
  diagNote(kind: string, message: string): Promise<void>;
  /** Run read-only API probes; resolves a short per-probe summary. */
  diagRunProbes(gps: GpsFix): Promise<string>;
  /** Write diagnostics.json/meta.json/profiles.json ZIP; resolves its path. */
  diagExportZip(buildStamp: string): Promise<string>;
}
