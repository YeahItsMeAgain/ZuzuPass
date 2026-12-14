import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import jsQR from "jsqr";

import { BUILD_STAMP } from "./buildInfo";
import { platform, errorText } from "./platform";
import type {
  BusProfile,
  BusRoute,
  BusStop,
  DiagEntry,
  GpsFix,
  RunResult,
} from "./platform";

// Default destination: מסוף שכונה ירוקה, Kfar Saba (line 14 terminus).
const GREEN_TERMINAL = { lat: 32.200307, lon: 34.891094 };
const GPS_FRESH_MS = 60_000;
/**
 * Last-resort `srcGPS` anchor for text search when neither a manual
 * fix nor any saved bus exists yet. The search endpoint requires a
 * non-zero fix but matches by line number; `nearestStop` from such a
 * search is ignored (picks default to first/last stop).
 */
const SEARCH_ANCHOR: GpsFix = { lat: 32.0853, lon: 34.7818 };

function validFix(lat: number | undefined, lon: number | undefined): GpsFix | null {
  if (lat === undefined || lon === undefined) return null;
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return null;
  if (lat === 0 && lon === 0) return null;
  if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return null;
  return { lat, lon };
}

/**
 * The saved departure (first) stop's coords, used as fake GPS for
 * approval + createRide so the daily flow needs no device location
 * (diag17-proven: server accepted srcGPS exactly at the departure
 * stop). Falls back to the saved destination coords for legacy
 * profiles saved before boarding coords were stored.
 */
function savedDepartureFix(p: BusProfile | null | undefined): GpsFix | null {
  if (!p) return null;
  return validFix(p.boardingLat, p.boardingLon) ?? validFix(p.destinationLat, p.destinationLon);
}
// Bounds for the server's timeLeftForActiveRide value: at or below the
// first bound it is seconds, at or below the second it is milliseconds,
// above that a plausible epoch-ms expiry instant.
const TIME_LEFT_SECONDS_MAX = 86_400;
const TIME_LEFT_MS_MAX = 86_400_000;

function newId(): string {
  const c = globalThis.crypto as Crypto | undefined;
  if (c && "randomUUID" in c) return c.randomUUID();
  return `p-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
}

function formatCoord(value: number): string {
  return value.toFixed(5);
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function diagTime(tsSeconds: number): string {
  return new Date(tsSeconds * 1000).toLocaleTimeString([], { hour12: false });
}

function formatExpiryDate(iso: string, nowMs: number): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const sameDay = d.toDateString() === new Date(nowMs).toDateString();
  return sameDay
    ? time
    : `${d.toLocaleDateString([], { day: "numeric", month: "short" })} ${time}`;
}

function formatCreatedTime(createdAt: number): string {
  const d = new Date(createdAt);
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function formatDuration(totalSeconds: number): string {
  const total = Math.max(0, Math.ceil(totalSeconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  return hours >= 1
    ? `${hours}:${pad2(minutes)}:${pad2(seconds)}`
    : `${pad2(minutes)}:${pad2(seconds)}`;
}

function numericTimeLeftToSeconds(value: number, createdAt: number): number | null {
  if (!Number.isFinite(value)) return null;
  if (value <= 0) return 0;
  if (value <= TIME_LEFT_SECONDS_MAX) return value;
  if (value <= TIME_LEFT_MS_MAX) return value / 1000;
  // Plausible future epoch-ms expiry instant.
  const diffMs = value - createdAt;
  return diffMs > 0 ? diffMs / 1000 : 0;
}

/**
 * Parse the server's timeLeftForActiveRide into seconds remaining from
 * creation. Finite numbers / numeric strings are seconds (<= 86400),
 * milliseconds (<= 86_400_000) or epoch-ms (larger); ISO strings are
 * parsed as instants. Anything else is null — the raw value is never
 * rendered.
 */
function parseTimeLeftSeconds(raw: unknown, createdAt: number): number | null {
  if (typeof raw === "number") return numericTimeLeftToSeconds(raw, createdAt);
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (trimmed === "") return null;
    if (/^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(trimmed)) {
      return numericTimeLeftToSeconds(Number(trimmed), createdAt);
    }
    const parsed = Date.parse(trimmed);
    if (Number.isFinite(parsed)) {
      const diffMs = parsed - createdAt;
      return diffMs > 0 ? diffMs / 1000 : 0;
    }
  }
  return null;
}

/** Raw wire ids may be numbers (picker) or strings (legacy profiles). */
function sameId(a: unknown, b: unknown): boolean {
  return (
    a !== undefined &&
    a !== null &&
    b !== undefined &&
    b !== null &&
    String(a) === String(b)
  );
}

function hasId(v: unknown): boolean {
  return v !== undefined && v !== null && String(v) !== "";
}

function maskedCode(payload: string): string {
  // Show the distinguishing tail (serial/licence digits), not the
  // last-3 operator suffix which is identical on every bus.
  return `••••${payload.slice(-8)}`;
}

function shortErrorText(message: string): string {
  const collapsed = message.replace(/\s+/g, " ").trim();
  return collapsed.length > 180 ? `${collapsed.slice(0, 177)}…` : collapsed;
}

function isCameraPermissionErrorText(message: string): boolean {
  return message.toLowerCase().includes("camera permission");
}

function isScanCancelledText(message: string): boolean {
  const lower = message.toLowerCase();
  return (
    lower.includes("cancel") ||
    lower.includes("no content") ||
    lower.includes("no-content") ||
    lower.includes("empty scan")
  );
}

/** CustomEvent MainActivity.kt dispatches into the webview on hardware back. */
const HARDWARE_BACK_EVENT = "zuzupass:hardware-back";

function isLoggedOutText(message: string): boolean {
  const lower = message.toLowerCase();
  return (
    lower.includes("not logged in") ||
    lower.includes("logged out") ||
    lower.includes("unauthorized") ||
    lower.includes("401") ||
    lower.includes("log in")
  );
}

/** Clipboard with a textarea fallback; resolves false instead of throwing. */
async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
    throw new Error("clipboard unavailable");
  } catch {
    try {
      const ta = document.createElement("textarea");
      ta.className = "copy-fallback";
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand("copy");
      ta.remove();
      return ok;
    } catch {
      return false;
    }
  }
}

type CopyState = "" | "ok" | "fail";

type Screen =
  | "home"
  | "add-scan"
  | "add-details"
  | "create-confirm"
  | "ticket"
  | "diagnostics";

type GpsState =
  | { kind: "idle" }
  | { kind: "fetching" }
  | { kind: "ready"; fix: GpsFix; fetchedAt: number }
  | { kind: "manual"; fix: GpsFix }
  | { kind: "failed"; message: string };

interface TicketSession {
  profile: BusProfile;
  result: RunResult;
  qrDataUrl: string;
  createdAt: number;
}

type CreateError =
  | { kind: "conflict"; message: string }
  | { kind: "duplicate"; message: string }
  | { kind: "loggedout"; message: string }
  | { kind: "generic"; message: string };

function ticketExpiry(session: TicketSession, nowMs: number): {
  expired: boolean;
  value: string;
} {
  const parsedSeconds = parseTimeLeftSeconds(
    session.result.ticket.timeLeftForActiveRide,
    session.createdAt,
  );
  if (parsedSeconds === null) {
    // No usable duration field: derive remaining time from the
    // server expiry instant instead of ever printing it raw.
    const expiryMs = session.result.ticket.date
      ? Date.parse(session.result.ticket.date)
      : NaN;
    if (Number.isFinite(expiryMs)) {
      const remaining = (expiryMs - session.createdAt) / 1000;
      if (remaining <= 0) return { expired: true, value: "Expired" };
      return { expired: false, value: formatDuration(remaining) };
    }
    return {
      expired: false,
      value: `Time left unavailable · created ${formatCreatedTime(session.createdAt)}`,
    };
  }
  const remaining = parsedSeconds - (nowMs - session.createdAt) / 1000;
  if (remaining <= 0) return { expired: true, value: "Expired" };
  return { expired: false, value: formatDuration(remaining) };
}

export default function App() {
  const [screen, setScreen] = useState<Screen>("home");
  const [loggedIn, setLoggedIn] = useState(false);
  const [hasPending, setHasPending] = useState(false);
  const [homeLoading, setHomeLoading] = useState(true);
  const [homeError, setHomeError] = useState("");
  const [profiles, setProfiles] = useState<BusProfile[]>([]);
  const [highlightedProfileId, setHighlightedProfileId] = useState<string | null>(null);

  const [gps, setGps] = useState<GpsState>({ kind: "idle" });
  const [now, setNow] = useState(() => Date.now());
  const [manualLat, setManualLat] = useState("");
  const [manualLon, setManualLon] = useState("");
  const [manualError, setManualError] = useState("");

  const [busy, setBusy] = useState("");
  const [loginError, setLoginError] = useState("");
  const [loginHintLabel, setLoginHintLabel] = useState<string | null>(null);
  const [accountOpen, setAccountOpen] = useState(false);
  const [homeActionError, setHomeActionError] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Add-bus wizard draft. draftId null = new bus, set = edit that bus.
  const [draftId, setDraftId] = useState<string | null>(null);
  const [payload, setPayload] = useState("");
  const [agency, setAgency] = useState<number | null>(null);
  const [validatedPayload, setValidatedPayload] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [timeLabel, setTimeLabel] = useState("");
  const [boardingName, setBoardingName] = useState("");
  const [destinationName, setDestinationName] = useState("");
  const [destLat, setDestLat] = useState(String(GREEN_TERMINAL.lat));
  const [destLon, setDestLon] = useState(String(GREEN_TERMINAL.lon));
  // Official route picker (add-details): suggest list, picked route
  // and its stops. Ids stay raw (numbers from the server).
  const [pickerRoutes, setPickerRoutes] = useState<BusRoute[]>([]);
  const [pickerFilter, setPickerFilter] = useState("");
  const [pickerLoading, setPickerLoading] = useState(false);
  const [pickerError, setPickerError] = useState("");
  const [searchHint, setSearchHint] = useState("");
  const [selectedRoute, setSelectedRoute] = useState<BusRoute | null>(null);
  const [routeStops, setRouteStops] = useState<BusStop[]>([]);
  const [stopsLoading, setStopsLoading] = useState(false);
  const [stopsError, setStopsError] = useState("");
  const [departureStop, setDepartureStop] = useState<BusStop | null>(null);
  const [destinationStop, setDestinationStop] = useState<BusStop | null>(null);
  const [showPaste, setShowPaste] = useState(false);
  const [scanError, setScanError] = useState("");
  const [scanHint, setScanHint] = useState("");
  const [saveError, setSaveError] = useState("");

  // Create-confirm + ticket.
  const [selectedProfile, setSelectedProfile] = useState<BusProfile | null>(null);
  // Per-ride destination picker on create-confirm (loaded stops).
  const [confirmStops, setConfirmStops] = useState<BusStop[]>([]);
  const [confirmStopsLoading, setConfirmStopsLoading] = useState(false);
  const [confirmDestination, setConfirmDestination] = useState<BusStop | null>(null);
  const [confirmStopsNote, setConfirmStopsNote] = useState("");
  const [confirmValidWarning, setConfirmValidWarning] = useState("");
  const [createError, setCreateError] = useState<CreateError | null>(null);
  const [ticketSession, setTicketSession] = useState<TicketSession | null>(null);
  const [ticketDiscarded, setTicketDiscarded] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [copiedDebug, setCopiedDebug] = useState<CopyState>("");
  const [qrError, setQrError] = useState(false);
  const [copiedError, setCopiedError] = useState<CopyState>("");

  // Diagnostics screen.
  const [diagEntries, setDiagEntries] = useState<DiagEntry[]>([]);
  const [diagSummary, setDiagSummary] = useState("");
  const [diagPath, setDiagPath] = useState("");
  const [diagError, setDiagError] = useState("");
  const [copiedDiag, setCopiedDiag] = useState<CopyState>("");
  const [diagKindFilter, setDiagKindFilter] = useState<string>("all");
  const [recoverFailed, setRecoverFailed] = useState(false);
  const [diagSearch, setDiagSearch] = useState("");

  const loginCardRef = useRef<HTMLElement | null>(null);
  const loginButtonRef = useRef<HTMLButtonElement | null>(null);
  const gpsPromiseRef = useRef<Promise<GpsFix | null> | null>(null);
  /** True only while awaiting the camera scan itself (not validation). */
  const scanInProgressRef = useRef(false);
  const imageInputRef = useRef<HTMLInputElement | null>(null);
  /** Saved picker trio while editing, for stop-list defaults. */
  const savedTrioRef = useRef<{
    routeId: unknown;
    departureStopId: unknown;
    destinationStopId: unknown;
  } | null>(null);
  /** Agency the suggest list was loaded for (one-shot per wizard entry). */
  const pickerLoadedRef = useRef<number | null>(null);
  const ticketSessionRef = useRef<TicketSession | null>(null);

  const refresh = useCallback(async (showLoading = false) => {
    if (showLoading) setHomeLoading(true);
    try {
      const s = await platform.authStatus();
      setLoggedIn(s.loggedIn);
      setHasPending(s.hasPendingTicket);
      setProfiles(await platform.listProfiles());
      setHomeError("");
      setCopiedError("");
    } catch (e) {
      setHomeError(errorText(e));
      setCopiedError("");
    } finally {
      if (showLoading) setHomeLoading(false);
    }
  }, []);

  /** Fire-and-forget one-line journal note; never carries tokens. */
  const diagNoteLine = useCallback((kind: string, message: string) => {
    const oneLine = message.replace(/\s+/g, " ").trim().slice(0, 300);
    void platform
      .diagNote(kind, oneLine)
      .catch(() => {});
  }, []);

  const loadDiag = useCallback(async () => {
    try {
      setDiagEntries(await platform.diagJournal());
    } catch {
      /* transcript stays as-is */
    }
  }, []);

  useEffect(() => {
    if (screen === "diagnostics") void loadDiag();
  }, [screen, loadDiag]);

  useEffect(() => {
    void refresh(true);
    diagNoteLine("app", `started · ${BUILD_STAMP}`);
    let unlisten: (() => void) | undefined;
    platform
      .onAuthCallback(() => {
        void (async () => {
          setBusy("Finishing log-in…");
          setLoginError("");
          try {
            await platform.loginExchange();
            diagNoteLine("auth", "logged in (browser callback)");
            await refresh();
            setLoginHintLabel(null);
            setCreateError((prev) =>
              prev?.kind === "loggedout" ? null : prev,
            );
          } catch (e) {
            diagNoteLine("auth", `login exchange failed: ${shortErrorText(errorText(e))}`);
            setLoginError(errorText(e));
          } finally {
            setBusy("");
          }
        })();
      })
      .then((u) => {
        unlisten = u;
      })
      .catch(() => {});
    return () => unlisten?.();
  }, [refresh]);

  useEffect(() => {
    window.scrollTo(0, 0);
  }, [screen]);

  useEffect(() => {
    if (!highlightedProfileId) return;
    const t = setTimeout(() => setHighlightedProfileId(null), 4000);
    return () => clearTimeout(t);
  }, [highlightedProfileId]);

  const needsTick =
    ticketSession !== null && (screen === "home" || screen === "ticket");

  useEffect(() => {
    if (!needsTick) return;
    setNow(Date.now());
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [needsTick]);

  /** Busy-flag helper: callers render the busy state into their own
   *  primary button and handle errors screen-locally. */
  async function runBusy(name: string, fn: () => Promise<void>) {
    setBusy(name);
    try {
      await fn();
    } finally {
      setBusy("");
    }
  }

  /**
   * The single GPS fetch path. Stamps fetchedAt when getGps() resolves.
   * Resolves to the fix, or null on failure (existing callers ignore it).
   */
  const refreshGps = useCallback(async (): Promise<GpsFix | null> => {
    if (gpsPromiseRef.current) return gpsPromiseRef.current;
    const p = (async (): Promise<GpsFix | null> => {
      setGps({ kind: "fetching" });
      try {
        const fix = await platform.getGps();
        setGps({ kind: "ready", fix, fetchedAt: Date.now() });
        diagNoteLine(
          "gps",
          `fix ${formatCoord(fix.lat)}, ${formatCoord(fix.lon)}`,
        );
        return fix;
      } catch (e) {
        setGps({ kind: "failed", message: errorText(e) });
        diagNoteLine("gps", `failed: ${shortErrorText(errorText(e))}`);
        return null;
      }
    })();
    gpsPromiseRef.current = p;
    try {
      return await p;
    } finally {
      if (gpsPromiseRef.current === p) gpsPromiseRef.current = null;
    }
  }, []);

  function goHome() {
    setScreen("home");
    setConfirmDeleteId(null);
    setConfirmDiscard(false);
    setCreateError(null);
    setManualError("");
    setHomeActionError("");
  }

  // Hardware back (Android): MainActivity forwards the press as a
  // cancelable CustomEvent and only exits the app if this listener does
  // not preventDefault(). Consume it everywhere except Home, where the
  // default exit stands. In the browser mock nothing dispatches it.
  useEffect(() => {
    const onHardwareBack = (e: Event) => {
      if (scanInProgressRef.current) {
        // No separate scanner activity exists: the barcode plugin overlays
        // the camera preview in this same activity and has no back
        // handling, so cancel the scan here (rejects the pending scan,
        // which doScan already surfaces as "Scan cancelled.").
        e.preventDefault();
        void platform.cancelScan().catch(() => {});
        return;
      }
      if (busy && screen !== "home") {
        // A busy operation's on-screen Back button is disabled; swallow
        // the press rather than navigate away (or exit) mid-operation.
        e.preventDefault();
        return;
      }
      switch (screen) {
        case "ticket":
          e.preventDefault();
          setConfirmDiscard(false);
          setScreen("home");
          break;
        case "create-confirm":
          e.preventDefault();
          goHome();
          break;
        case "add-details":
          e.preventDefault();
          setScreen("add-scan");
          break;
        case "add-scan":
          e.preventDefault();
          goHome();
          break;
        case "diagnostics":
          e.preventDefault();
          goHome();
          break;
        case "home":
        default:
          break;
      }
    };
    window.addEventListener(HARDWARE_BACK_EVENT, onHardwareBack);
    return () => window.removeEventListener(HARDWARE_BACK_EVENT, onHardwareBack);
  }, [screen, busy]);

  useEffect(() => {
    ticketSessionRef.current = ticketSession;
  }, [ticketSession]);

  // Adopt a recovered ticket (persisted storage, server fetch, or
  // journal rescan) as the live session: regenerate QR, persist,
  // re-post the ongoing notification. False when already expired.
  function adoptRecoveredTicket(
    profile: BusProfile,
    ticket: { journeyQr: string; timeLeftForActiveRide?: unknown; date?: string },
    createdAt: number,
    via: string,
  ): boolean {
    const session: TicketSession = {
      profile,
      result: {
        approval: {
          replyId: "",
          messageId: "",
          journeyAccessPointNumber: profile.payload ?? "",
          anotherRequestIsNeeded: false,
        },
        createRideRequest: null,
        ticket: {
          journeyQr: ticket.journeyQr,
          timeLeftForActiveRide: ticket.timeLeftForActiveRide,
          date: ticket.date,
        },
        approvalRaw: null,
        createRaw: null,
      },
      qrDataUrl: "",
      createdAt,
    };
    if (ticketExpiry(session, Date.now()).expired) return false;
    setTicketSession(session);
    setTicketDiscarded(false);
    void generateTicketQr(session);
    void platform
      .saveActiveTicket({
        profile,
        journeyQr: ticket.journeyQr,
        timeLeftForActiveRide: ticket.timeLeftForActiveRide,
        date: ticket.date,
        createdAt,
      })
      .catch(() => {});
    void platform
      .showTicketNotification(
        profile.label || "ZuzuPass ticket",
        `${profile.boardingPointName} → ${profile.destinationName}`,
      )
      .then((status) => diagNoteLine("ticket", `notification ${via}: ${status}`))
      .catch(() => {});
    return true;
  }

  // Server recovery via rides/lastActiveRide (official
  // GetActiveRideThunk). Works only when that payload carries a
  // journeyQr; profile matched from saved buses when possible.
  async function restoreActiveRideFromServer(): Promise<boolean> {
    const t = await platform.fetchActiveRide().catch(() => null);
    if (!t?.journeyQr) return false;
    const match =
      profiles.find(
        (p) =>
          p.routeShortName &&
          t.routeShortName &&
          p.routeShortName === t.routeShortName &&
          p.destinationName === t.destinationName,
      ) ??
      profiles.find(
        (p) => p.routeShortName && t.routeShortName && p.routeShortName === t.routeShortName,
      );
    const profile: BusProfile = match ?? {
      id: "active-ride",
      label: t.routeShortName ? `Line ${t.routeShortName}` : "Active ride",
      payload: "",
      boardingPointName: t.boardingPointName,
      destinationName: t.destinationName,
      destinationLat: t.destinationLat ?? 0,
      destinationLon: t.destinationLon ?? 0,
      routeShortName: t.routeShortName,
      departureStopName: t.boardingPointName || undefined,
      boardingLat: t.boardingLat,
      boardingLon: t.boardingLon,
    };
    const parsedDate = t.date ? Date.parse(t.date) : NaN;
    const createdAt = Number.isFinite(parsedDate) ? parsedDate : Date.now();
    const ok = adoptRecoveredTicket(
      profile,
      {
        journeyQr: t.journeyQr,
        timeLeftForActiveRide: t.timeLeftForActiveRide,
        date: t.date,
      },
      createdAt,
      "server-recovery",
    );
    if (ok) diagNoteLine("ticket", "active ticket recovered from server");
    return ok;
  }

  async function doRecoverActiveRide() {
    setRecoverFailed(false);
    try {
      await runBusy("Recovering ticket…", async () => {
        const ok = await restoreActiveRideFromServer();
        if (ok) {
          setScreen("ticket");
        } else {
          setRecoverFailed(true);
        }
      });
    } catch {
      setRecoverFailed(true);
    }
  }

  // Restore a persisted active ticket on launch (survives restarts
  // for the ride's validity window; cleared at expiry/discard).
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const stored = await platform.loadActiveTicket().catch(() => null);
      if (cancelled) return;
      if (!stored?.journeyQr) {
        await restoreActiveRideFromServer();
        return;
      }
      const ok = adoptRecoveredTicket(
        stored.profile,
        {
          journeyQr: stored.journeyQr,
          timeLeftForActiveRide: stored.timeLeftForActiveRide,
          date: stored.date,
        },
        stored.createdAt,
        "restore",
      );
      if (!ok) void platform.clearActiveTicket();
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Ticket screen is a fullscreen presentation (native immersive +
  // max brightness via the activity bridge; wake lock as backstop).
  useEffect(() => {
    if (screen !== "ticket" || !ticketSession) return;
    void platform.setTicketFullscreen(true);
    let lock: { release(): Promise<void> } | null = null;
    (async () => {
      try {
        const wl = (navigator as unknown as { wakeLock?: { request(t: string): Promise<{ release(): Promise<void> }> } }).wakeLock;
        if (wl) lock = await wl.request("screen");
      } catch {
        /* wake lock unsupported in this webview */
      }
    })();
    return () => {
      void platform.setTicketFullscreen(false);
      void lock?.release().catch(() => {});
    };
  }, [screen, ticketSession]);

  // Ongoing notification ends when the ticket expires.
  useEffect(() => {
    if (ticketSession && ticketExpiry(ticketSession, Date.now()).expired) {
      void platform.hideTicketNotification();
      void platform.clearActiveTicket();
    }
  }, [ticketSession, now]);

  // Notification tap -> show ticket fullscreen; its Close action ->
  // discard (native MainActivity dispatches these window events).
  useEffect(() => {
    const onOpen = () => {
      if (!ticketSessionRef.current) return;
      setConfirmDiscard(false);
      setScreen("ticket");
    };
    const onClosed = () => discardTicket();
    window.addEventListener("zuzupass:open-ticket", onOpen);
    window.addEventListener("zuzupass:ticket-closed", onClosed);
    return () => {
      window.removeEventListener("zuzupass:open-ticket", onOpen);
      window.removeEventListener("zuzupass:ticket-closed", onClosed);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function doLoginStart() {
    setLoginError("");
    try {
      await runBusy("Opening browser…", async () => {
        const url = await platform.loginStart();
        setHasPending(true);
        await platform.openUrl(url);
      });
      diagNoteLine("auth", "login started");
    } catch (e) {
      diagNoteLine("auth", `login start failed: ${shortErrorText(errorText(e))}`);
      setLoginError(errorText(e));
    }
  }

  async function doLoginExchange() {
    setLoginError("");
    try {
      await runBusy("Finishing log-in…", async () => {
        await platform.loginExchange();
        await refresh();
      });
      diagNoteLine("auth", "logged in");
      setLoginHintLabel(null);
      setCreateError((prev) => (prev?.kind === "loggedout" ? null : prev));
    } catch (e) {
      diagNoteLine("auth", `login exchange failed: ${shortErrorText(errorText(e))}`);
      setLoginError(errorText(e));
    }
  }

  async function doLogout() {
    setLoginError("");
    try {
      await runBusy("Logging out…", async () => {
        await platform.logout();
        await refresh();
      });
      setAccountOpen(false);
      diagNoteLine("auth", "logged out");
      setLoginHintLabel(null);
    } catch (e) {
      diagNoteLine("auth", `logout failed: ${shortErrorText(errorText(e))}`);
      setLoginError(errorText(e));
    }
  }

  // ---------- Wizard ----------

  function clearWizardMessages() {
    setScanError("");
    setScanHint("");
    setSaveError("");
    setShowPaste(false);
  }

  function resetPicker() {
    setPickerRoutes([]);
    setPickerFilter("");
    setPickerLoading(false);
    setPickerError("");
    setSearchHint("");
    setSelectedRoute(null);
    setRouteStops([]);
    setStopsLoading(false);
    setStopsError("");
    setDepartureStop(null);
    setDestinationStop(null);
    pickerLoadedRef.current = null;
  }

  function applyDepartureStop(stop: BusStop) {
    setDepartureStop(stop);
    setBoardingName(stop.description);
  }

  function applyDestinationStop(stop: BusStop) {
    setDestinationStop(stop);
    setDestinationName(stop.description);
    setDestLat(String(stop.lat));
    setDestLon(String(stop.lon));
  }

  function startNewWizard() {
    setDraftId(null);
    setPayload("");
    setAgency(null);
    setValidatedPayload(null);
    setLabel("");
    setTimeLabel("");
    setBoardingName("");
    setDestinationName("");
    setDestLat(String(GREEN_TERMINAL.lat));
    setDestLon(String(GREEN_TERMINAL.lon));
    savedTrioRef.current = null;
    resetPicker();
    clearWizardMessages();
    setScreen("add-scan");
  }

  function startEditWizard(p: BusProfile) {
    setDraftId(p.id);
    setPayload(p.payload);
    setAgency(null);
    setValidatedPayload(null);
    // Saved labels are `${timeLabel} — ${label}`; split back apart.
    const sep = p.label.indexOf(" — ");
    if (sep > 0) {
      setTimeLabel(p.label.slice(0, sep));
      setLabel(p.label.slice(sep + 3));
    } else {
      setTimeLabel("");
      setLabel(p.label);
    }
    setBoardingName(p.boardingPointName ?? "");
    setDestinationName(p.destinationName ?? "");
    setDestLat(
      Number.isFinite(p.destinationLat)
        ? String(p.destinationLat)
        : String(GREEN_TERMINAL.lat),
    );
    setDestLon(
      Number.isFinite(p.destinationLon)
        ? String(p.destinationLon)
        : String(GREEN_TERMINAL.lon),
    );
    // Restore picker selections when the profile carries the trio.
    resetPicker();
    savedTrioRef.current = {
      routeId: p.routeId,
      departureStopId: p.departureStopId,
      destinationStopId: p.destinationStopId,
    };
    if (hasId(p.routeId) && hasId(p.departureStopId) && hasId(p.destinationStopId)) {
      const depName = p.departureStopName ?? p.boardingPointName ?? "";
      setSelectedRoute({
        routeId: p.routeId,
        routeShortName: p.routeShortName ?? "",
        lineCatalogNumber: p.lineCatalogNumber ?? "",
        lineDirection: p.lineDirection ?? "",
        stops: [],
      });
      setDepartureStop({
        id: p.departureStopId,
        description: depName,
        lat: p.boardingLat ?? p.destinationLat ?? GREEN_TERMINAL.lat,
        lon: p.boardingLon ?? p.destinationLon ?? GREEN_TERMINAL.lon,
      });
      setDestinationStop({
        id: p.destinationStopId,
        description: p.destinationName ?? "",
        lat: p.destinationLat ?? GREEN_TERMINAL.lat,
        lon: p.destinationLon ?? GREEN_TERMINAL.lon,
      });
    }
    clearWizardMessages();
    setScreen("add-details");
    // Pre-validate the stored code so the chip shows; a failure here is
    // surfaced by Continue's own validation instead.
    void (async () => {
      try {
        const info = await platform.validateScan(p.payload.trim());
        setAgency(info.agencyCode);
        setValidatedPayload(p.payload.trim());
      } catch {
        /* Continue will re-validate and show the error. */
      }
    })();
  }

  function onPayloadChange(value: string) {
    setPayload(value);
    setAgency(null);
    setValidatedPayload(null);
    resetPicker();
    setScanError("");
    setScanHint("");
  }

  async function applyScannedText(text: string) {
    setPayload(text);
    setAgency(null);
    setValidatedPayload(null);
    resetPicker();
    try {
      const info = await platform.validateScan(text.trim());
      setAgency(info.agencyCode);
      setValidatedPayload(text.trim());
      diagNoteLine(
        "scan",
        `ok ${maskedCode(text.trim())} operator ${info.agencyCode}`,
      );
    } catch (ve) {
      diagNoteLine("scan", `invalid code: ${shortErrorText(errorText(ve))}`);
      setScanError(errorText(ve));
    }
  }

  async function decodeQrFromImageFile(file: File): Promise<string | null> {
    // Preferred path: createImageBitmap goes through the platform image
    // decoders (HEIC/HEIF included on Android) and applies EXIF
    // orientation. The blob <img> path fails with "could not load image"
    // on HEIC gallery photos in some WebViews, so it is only a fallback.
    let objectUrl: string | null = null;
    let bitmap: ImageBitmap | null = null;
    // HEIC/HEIF gallery photos: many Android WebViews cannot decode
    // them through createImageBitmap/<img> at all, so transcode to
    // JPEG in-page first (lazy WASM chunk, only paid on HEIC picks).
    let workFile: Blob = file;
    try {
      const { isHeic, heicTo } = await import("heic-to/csp");
      const byName =
        /heic|heif/i.test(file.type) || /\.hei[cf]$/i.test(file.name);
      const detected = byName || (await isHeic(file).catch(() => false));
      if (detected) {
        diagNoteLine("scan", "image import: HEIC detected, transcoding");
        workFile = await heicTo({ blob: file, type: "image/jpeg", quality: 0.92 });
        diagNoteLine(
          "scan",
          `image import: HEIC transcoded (${Math.round(workFile.size / 1024)} KB)`,
        );
      }
    } catch (e) {
      // Transcoder unavailable/failed: original file paths below may
      // still work; journal the reason instead of failing silently.
      diagNoteLine(
        "scan",
        `image import: HEIC transcode failed: ${shortErrorText(errorText(e))}`,
      );
    }
    try {
      let source: ImageBitmap | HTMLImageElement;
      let srcW = 0;
      let srcH = 0;
      try {
        if (typeof createImageBitmap !== "function") throw new Error("unsupported");
        bitmap = await createImageBitmap(
          workFile,
          { imageOrientation: "from-image" } as ImageBitmapOptions,
        );
        source = bitmap;
        srcW = bitmap.width;
        srcH = bitmap.height;
      } catch (e) {
        diagNoteLine(
          "scan",
          `image import: bitmap decode failed: ${shortErrorText(errorText(e))}`,
        );
        objectUrl = URL.createObjectURL(workFile);
        const img = await new Promise<HTMLImageElement>((resolve, reject) => {
          const el = new Image();
          el.onload = () => resolve(el);
          el.onerror = () => reject(new Error("could not load image"));
          el.src = objectUrl as string;
        });
        source = img;
        srcW = img.naturalWidth;
        srcH = img.naturalHeight;
      }
      if (!srcW || !srcH) throw new Error("could not load image");
      // Multi-attempt decode: real bus-sticker photos (glare,
      // perspective, full-res camera frames) sit near jsQR's detection
      // edge, so fall through scales/engines/binarization/rotations
      // before giving up. First digit-shaped candidate wins (bus
      // codes are digits); any other text is kept as last resort.
      const draw = (maxDim: number, rotateDeg = 0): ImageData | null => {
        const scale = Math.min(1, maxDim / Math.max(srcW, srcH));
        const sw = Math.max(1, Math.round(srcW * scale));
        const sh = Math.max(1, Math.round(srcH * scale));
        const swapped = rotateDeg === 90 || rotateDeg === 270;
        const canvas = document.createElement("canvas");
        canvas.width = swapped ? sh : sw;
        canvas.height = swapped ? sw : sh;
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        if (!ctx) return null;
        if (rotateDeg) {
          ctx.translate(canvas.width / 2, canvas.height / 2);
          ctx.rotate((rotateDeg * Math.PI) / 180);
          ctx.drawImage(source, -sw / 2, -sh / 2, sw, sh);
        } else {
          ctx.drawImage(source, 0, 0, sw, sh);
        }
        return ctx.getImageData(0, 0, canvas.width, canvas.height);
      };
      const tryJsQr = (data: ImageData | null): string | null => {
        if (!data) return null;
        try {
          const res = jsQR(data.data, data.width, data.height, {
            inversionAttempts: "attemptBoth",
          });
          return res?.data ?? null;
        } catch {
          return null;
        }
      };
      const tryZxing = async (data: ImageData | null): Promise<string | null> => {
        if (!data) return null;
        try {
          const {
            QRCodeReader,
            RGBLuminanceSource,
            BinaryBitmap,
            HybridBinarizer,
            DecodeHintType,
            BarcodeFormat,
          } = await import("@zxing/library");
          const hints = new Map() as Map<any, any>;
          hints.set(DecodeHintType.TRY_HARDER, true);
          hints.set(DecodeHintType.POSSIBLE_FORMATS, [BarcodeFormat.QR_CODE]);
          const bmp = new BinaryBitmap(
            new HybridBinarizer(
              new RGBLuminanceSource(data.data, data.width, data.height),
            ),
          );
          return new QRCodeReader().decode(bmp, hints).getText();
        } catch {
          return null;
        }
      };
      const binarize = (data: ImageData): ImageData => {
        const { width, height } = data;
        const gray = new Uint8ClampedArray(width * height);
        const hist = new Array<number>(256).fill(0);
        for (let i = 0, j = 0; i < data.data.length; i += 4, j++) {
          const g = Math.round(
            0.299 * data.data[i] + 0.587 * data.data[i + 1] + 0.114 * data.data[i + 2],
          );
          gray[j] = g;
          hist[g]++;
        }
        let sum = 0;
        for (let i = 0; i < 256; i++) sum += i * hist[i];
        let sumB = 0;
        let wB = 0;
        let maxVar = -1;
        let thr = 140;
        for (let i = 0; i < 256; i++) {
          wB += hist[i];
          if (!wB) continue;
          const wF = width * height - wB;
          if (!wF) break;
          sumB += i * hist[i];
          const mB = sumB / wB;
          const mF = (sum - sumB) / wF;
          const between = wB * wF * (mB - mF) * (mB - mF);
          if (between > maxVar) {
            maxVar = between;
            thr = i;
          }
        }
        const out = new ImageData(width, height);
        for (let j = 0, i = 0; j < gray.length; j++, i += 4) {
          const v = gray[j] > thr ? 255 : 0;
          out.data[i] = v;
          out.data[i + 1] = v;
          out.data[i + 2] = v;
          out.data[i + 3] = 255;
        }
        return out;
      };
      let fallbackText: string | null = null;
      const accept = (text: string | null, via: string): string | null => {
        const t = text?.trim() ?? "";
        if (!t) return null;
        if (/^\d{14,200}$/.test(t)) {
          diagNoteLine("scan", `image import: decoded via ${via}`);
          return t;
        }
        fallbackText ??= t;
        return null;
      };
      let hit = accept(tryJsQr(draw(1600)), "jsqr-1600");
      if (hit) return hit;
      hit = accept(await tryZxing(draw(3200)), "zxing-native");
      if (hit) return hit;
      hit = accept(tryJsQr(draw(3200)), "jsqr-native");
      if (hit) return hit;
      const binData = draw(2200);
      if (binData) {
        const bin = binarize(binData);
        hit = accept(tryJsQr(bin), "jsqr-binarized");
        if (hit) return hit;
        hit = accept(await tryZxing(bin), "zxing-binarized");
        if (hit) return hit;
      }
      hit = accept(await tryZxing(draw(1600, 90)), "zxing-rot90");
      if (hit) return hit;
      hit = accept(await tryZxing(draw(1600, 270)), "zxing-rot270");
      if (hit) return hit;
      return fallbackText;
    } finally {
      bitmap?.close();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    }
  }

  async function doImportImage(file: File) {
    setScanError("");
    setScanHint("");
    try {
      await runBusy("Reading image…", async () => {
        const text = await decodeQrFromImageFile(file);
        if (!text || !text.trim()) {
          diagNoteLine("scan", "image import: no QR found");
          setScanError(
            "No QR code found in that image — try a clearer photo straight-on.",
          );
          return;
        }
        diagNoteLine("scan", `image import: ${maskedCode(text.trim())}`);
        await applyScannedText(text);
      });
    } catch (e) {
      diagNoteLine("scan", `image import failed: ${shortErrorText(errorText(e))}`);
      const isHeic =
        /heic|heif/i.test(file.type) || /\.hei[cf]$/i.test(file.name);
      setScanError(
        isHeic
          ? "Couldn't read that HEIC photo — take a screenshot of the QR code instead, or choose a JPG/PNG photo."
          : errorText(e),
      );
    }
  }

  async function doScan() {
    setScanError("");
    setScanHint("");
    try {
      await runBusy("scanning…", async () => {
        let text = "";
        scanInProgressRef.current = true;
        try {
          text = await platform.scanQr();
        } catch (e) {
          const msg = errorText(e);
          if (!isCameraPermissionErrorText(msg) && isScanCancelledText(msg)) {
            diagNoteLine("scan", "cancelled");
            setScanHint("Scan cancelled.");
            return;
          }
          throw e;
        } finally {
          scanInProgressRef.current = false;
        }
        if (!text.trim()) {
          diagNoteLine("scan", "cancelled (empty)");
          setScanHint("Scan cancelled.");
          return;
        }
        await applyScannedText(text);
      });
    } catch (e) {
      diagNoteLine("scan", `failed: ${shortErrorText(errorText(e))}`);
      setScanError(errorText(e));
    }
  }

  async function onScanContinue() {
    if (isPayloadValidated) {
      setScanError("");
      setScreen("add-details");
      return;
    }
    setScanError("");
    try {
      await runBusy("validating…", async () => {
        const info = await platform.validateScan(payload.trim());
        setAgency(info.agencyCode);
        setValidatedPayload(payload.trim());
      });
    } catch (e) {
      setScanError(errorText(e));
      return;
    }
    setScreen("add-details");
  }

  /**
   * Picker anchor without ever prompting for device location:
   * explicit preferred fix, else a manual fix set this session, else
   * an already-fetched device fix (diagnostics), else any saved
   * bus's departure-stop coords. Null -> search uses SEARCH_ANCHOR;
   * suggest is skipped (search by line number instead).
   */
  async function fixForPicker(preferred?: GpsFix | null): Promise<GpsFix | null> {
    if (preferred) return preferred;
    if (gps.kind === "manual") return gps.fix;
    if (gps.kind === "ready") return gps.fix;
    for (const p of [...profiles].reverse()) {
      const fix = savedDepartureFix(p);
      if (fix) return fix;
    }
    return null;
  }

  async function loadSuggestRoutes() {
    if (agency === null || pickerLoadedRef.current === agency) return;
    pickerLoadedRef.current = agency;
    setPickerLoading(true);
    setPickerError("");
    setSearchHint("");
    try {
      const fix = await fixForPicker();
      if (!fix) {
        setSearchHint("Search by line number — no location needed.");
        return;
      }
      const routes = await platform.suggestBusRoutes(agency, "he", fix);
      setPickerRoutes(routes);
      if (routes.length === 0) {
        setPickerError("No nearby routes found for this location.");
      }
    } catch (e) {
      setPickerError(errorText(e));
    } finally {
      setPickerLoading(false);
    }
  }

  // Official picker leads with suggest on entering the details step.
  useEffect(() => {
    if (
      screen === "add-details" &&
      agency !== null &&
      pickerLoadedRef.current !== agency
    ) {
      void loadSuggestRoutes();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [screen, agency]);

  async function doPickerSearch() {
    if (agency === null || !pickerFilter.trim()) return;
    setPickerLoading(true);
    setSearchHint("");
    try {
      const fix = (await fixForPicker()) ?? SEARCH_ANCHOR;
      const routes = await platform.searchBusRoutes(
        pickerFilter.trim(),
        agency,
        "he",
        fix,
      );
      if (routes.length > 0) {
        setPickerRoutes(routes);
      } else {
        setSearchHint("No routes matched that search — showing nearby routes");
      }
    } catch {
      // Non-fatal by design: the suggest list stays on screen.
      setSearchHint("Search unavailable — showing nearby routes");
    } finally {
      setPickerLoading(false);
    }
  }

  async function pickRoute(route: BusRoute) {
    setSelectedRoute(route);
    setStopsError("");
    setRouteStops([]);
    setStopsLoading(true);
    let stops: BusStop[] = route.stops ?? [];
    let stopsRoute: BusRoute = route;
    try {
      const fix =
        (await fixForPicker()) ??
        route.nearestStop ??
        route.stops?.[0] ??
        SEARCH_ANCHOR;
      if (fix) {
        const routes = await platform.getRouteStops(
          route.routeShortName,
          route.lineCatalogNumber,
          fix,
          "he",
        );
        const first =
          routes.find((r) => sameId(r.routeId, route.routeId)) ?? routes[0];
        if (first) {
          stopsRoute = first;
          if (first.stops && first.stops.length > 0) stops = first.stops;
        }
      }
    } catch {
      setStopsError(
        "Couldn't load the full stop list — showing stops from the nearby list.",
      );
    } finally {
      setStopsLoading(false);
    }
    setSelectedRoute(stopsRoute);
    setRouteStops(stops);
    if (stops.length === 0) return;
    const saved = savedTrioRef.current;
    const sameRouteAsSaved = saved ? sameId(saved.routeId, stopsRoute.routeId) : false;
    // Always board at the first stop and default alighting to the
    // last stop (no nearest-stop derivation from device location).
    // The stop dropdowns below still allow overrides when saving.
    const dep: BusStop =
      (sameRouteAsSaved && saved
        ? stops.find((s) => sameId(s.id, saved.departureStopId))
        : undefined) ??
      stops[0];
    const dest: BusStop =
      (sameRouteAsSaved && saved
        ? stops.find((s) => sameId(s.id, saved.destinationStopId))
        : undefined) ??
      stops[stops.length - 1];
    applyDepartureStop(dep);
    applyDestinationStop(dest);
  }

  async function doSaveWizard() {
    setSaveError("");
    try {
      await runBusy("saving…", async () => {
        const info = await platform.validateScan(payload.trim());
        setAgency(info.agencyCode);
        setValidatedPayload(payload.trim());
        const baseLabel =
          label.trim() ||
          (selectedRoute?.routeShortName
            ? `Line ${selectedRoute.routeShortName}`
            : "Bus");
        const profile: BusProfile = {
          id: draftId ?? newId(),
          label: timeLabel.trim()
            ? `${timeLabel.trim()} — ${baseLabel}`
            : baseLabel,
          payload: payload.trim(),
          boardingPointName: departureStop?.description ?? boardingName.trim(),
          destinationName: destinationStop?.description ?? destinationName.trim(),
          destinationLat: Number(destLat),
          destinationLon: Number(destLon),
          routeId: selectedRoute?.routeId,
          departureStopId: departureStop?.id,
          destinationStopId: destinationStop?.id,
          routeShortName: selectedRoute?.routeShortName || undefined,
          lineCatalogNumber: selectedRoute?.lineCatalogNumber,
          lineDirection: selectedRoute?.lineDirection,
          departureStopName: departureStop?.description,
          boardingLat: departureStop?.lat,
          boardingLon: departureStop?.lon,
        };
        setProfiles(await platform.saveProfile(profile));
        setHighlightedProfileId(profile.id);
      });
      setScreen("home");
    } catch (e) {
      setSaveError(errorText(e));
    }
  }

  // ---------- Create ticket ----------

  async function loadConfirmStops(p: BusProfile) {
    setConfirmStops([]);
    setConfirmDestination(null);
    setConfirmStopsNote("");
    setConfirmValidWarning("");
    const hasTrio =
      hasId(p.routeId) && hasId(p.departureStopId) && hasId(p.destinationStopId);
    const canLoadStops = Boolean(p.routeShortName && hasId(p.lineCatalogNumber));
    if (!hasTrio && !canLoadStops) return;
    // Non-blocking validate pre-flight on entry.
    if (hasTrio) {
      const agencyNum = Number(p.payload.trim().slice(-3));
      try {
        const res = await platform.validateRouteStops(
          [[p.routeId, p.departureStopId, p.destinationStopId]],
          "he",
          Number.isFinite(agencyNum) ? agencyNum : 0,
        );
        if (!res || res.length === 0) {
          setConfirmValidWarning(
            "Route check returned no matching route — you can still try creating the ticket.",
          );
        }
      } catch {
        setConfirmValidWarning(
          "Route check unavailable — you can still try creating the ticket.",
        );
      }
    }
    if (!canLoadStops) return;
    setConfirmStopsLoading(true);
    try {
      const fix = savedDepartureFix(p) ?? (await fixForPicker());
      if (!fix) {
        setConfirmStopsNote(
          "Couldn't load stops for this route — using saved destination.",
        );
        setConfirmStopsLoading(false);
        return;
      }
      const routes = await platform.getRouteStops(
        p.routeShortName as string,
        p.lineCatalogNumber,
        fix,
        "he",
      );
      const route = routes.find((r) => sameId(r.routeId, p.routeId));
      if (!route) {
        // Fail closed (DIAGNOSIS.md D4): no override — the saved profile
        // destination stands — instead of silently substituting another
        // route variant's stops.
        setConfirmStopsNote(
          "Saved route variant not found in loaded stops — using saved destination.",
        );
        setConfirmStopsLoading(false);
        return;
      }
      const stops = route.stops ?? [];
      if (stops.length === 0) {
        setConfirmStopsNote(
          "Couldn't load stops for this route — using saved destination.",
        );
        setConfirmStopsLoading(false);
        return;
      }
      setConfirmStops(stops);
      const dest = stops.find((s) => sameId(s.id, p.destinationStopId));
      if (!dest) {
        setConfirmStopsNote(
          "Saved destination stop is not on this route variant — using saved destination.",
        );
        setConfirmStopsLoading(false);
        return;
      }
      setConfirmDestination(dest);
      setConfirmStopsLoading(false);
    } catch {
      setConfirmStopsNote(
        "Couldn't load stops for this route — using saved destination.",
      );
      setConfirmStopsLoading(false);
    }
  }

  function goCreateConfirm(p: BusProfile) {
    setSelectedProfile(p);
    setGps((prev) => (prev.kind === "manual" ? { kind: "idle" } : prev));
    setCreateError(null);
    setManualError("");
    setConfirmDeleteId(null);
    setScreen("create-confirm");
    // No device location is fetched here: createRide synthesizes
    // srcGPS from the saved departure stop (see doCreateTicket).
    void loadConfirmStops(p);
  }

  function onProfileCreateTap(p: BusProfile) {
    if (!loggedIn) {
      setLoginHintLabel(p.label);
      loginCardRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
      loginButtonRef.current?.focus({ preventScroll: true });
      return;
    }
    goCreateConfirm(p);
  }

  function applyManualCoords(latStr: string, lonStr: string) {
    const lat = Number(latStr);
    const lon = Number(lonStr);
    const valid =
      latStr.trim() !== "" &&
      lonStr.trim() !== "" &&
      Number.isFinite(lat) &&
      Number.isFinite(lon) &&
      lat !== 0 &&
      lat >= -90 &&
      lat <= 90 &&
      lon >= -180 &&
      lon <= 180;
    if (!valid) {
      setManualError("Enter a valid latitude and longitude.");
      return;
    }
    setManualError("");
    setGps({ kind: "manual", fix: { lat, lon } });
  }

  function useManualLocation() {
    applyManualCoords(manualLat, manualLon);
  }

  function resetManualLocation() {
    setGps({ kind: "idle" });
    setManualLat("");
    setManualLon("");
    setManualError("");
  }

  async function doCreateTicket() {
    if (!selectedProfile) return;
    if (!loggedIn) {
      setCreateError({ kind: "loggedout", message: "not logged in" });
      return;
    }
    if (
      !selectedProfile.boardingPointName?.trim() ||
      !selectedProfile.destinationName?.trim()
    ) {
      return;
    }
    // No device location needed: a manually entered fix (Advanced
    // disclosure below) wins for this ride; otherwise synthesize
    // srcGPS from the saved departure (first) stop coords for BOTH
    // approval and createRide — diag17-proven coherent fake GPS.
    const profileSnapshot = selectedProfile;
    const fixDisplayed =
      gps.kind === "manual" ? gps.fix : savedDepartureFix(profileSnapshot);
    if (!fixDisplayed) {
      setCreateError({
        kind: "generic",
        message:
          "This saved bus has no departure coordinates — edit the bus details and re-pick the route stops, or enter a location manually below.",
      });
      return;
    }
    const createFix = fixDisplayed;
    setCreateError(null);
    let res!: RunResult;
    try {
      await runBusy("Creating your ticket…", async () => {
        res = await platform.runProfile(
          profileSnapshot.id,
          fixDisplayed,
          createFix,
          confirmDestination
            ? {
                id: confirmDestination.id,
                description: confirmDestination.description,
                lat: confirmDestination.lat,
                lon: confirmDestination.lon,
              }
            : undefined,
        );
      });
    } catch (e) {
      const raw = errorText(e);
      diagNoteLine(
        "ticket",
        `failed for ${profileSnapshot.label}: ${shortErrorText(raw)}`,
      );
      // Rust appends "; approval={...}" debug context to createRide
      // failures — keep it in the journal, out of the user's face.
      const message = raw.replace(/; approval=\{.*$/s, "");
      if (raw.includes("twiceRideLastHourError")) {
        setCreateError({
          kind: "duplicate",
          message:
            "You already have a ticket for this ride — the same ride can't be validated twice within an hour. Your existing ticket is still active.",
        });
      } else if (
        message.includes("409") ||
        message.toUpperCase().includes("CONFLICT")
      ) {
        setCreateError({ kind: "conflict", message });
      } else if (isLoggedOutText(message)) {
        setLoggedIn(false);
        setCreateError({ kind: "loggedout", message });
      } else {
        setCreateError({ kind: "generic", message });
      }
      return;
    }
    diagNoteLine("ticket", `created for ${profileSnapshot.label}`);
    const createdAt = Date.now();
    setTicketDiscarded(false);
    setConfirmDiscard(false);
    setCopiedDebug("");
    const session: TicketSession = {
      profile: profileSnapshot,
      result: res,
      qrDataUrl: "",
      createdAt,
    };
    setTicketSession(session);
    setScreen("ticket");
    void platform
      .saveActiveTicket({
        profile: profileSnapshot,
        journeyQr: res.ticket.journeyQr,
        timeLeftForActiveRide: res.ticket.timeLeftForActiveRide,
        date: res.ticket.date,
        createdAt,
      })
      .catch(() => {});
    void platform
      .showTicketNotification(
        profileSnapshot.label || "ZuzuPass ticket",
        `${profileSnapshot.boardingPointName} → ${profileSnapshot.destinationName}`,
      )
      .then((status) => diagNoteLine("ticket", `notification: ${status}`))
      .catch(() => {});
    void generateTicketQr(session);
  }

  async function generateTicketQr(session: TicketSession) {
    try {
      const url = await QRCode.toDataURL(session.result.ticket.journeyQr, {
        errorCorrectionLevel: "M",
        width: 512,
        margin: 4,
      });
      setTicketSession((prev) =>
        prev && prev.createdAt === session.createdAt
          ? { ...prev, qrDataUrl: url }
          : prev,
      );
      setQrError(false);
    } catch {
      setQrError(true);
    }
  }

  async function doDelete(id: string) {
    setHomeActionError("");
    try {
      await runBusy("deleting…", async () => {
        setProfiles(await platform.deleteProfile(id));
        setConfirmDeleteId(null);
      });
    } catch (e) {
      setHomeActionError(errorText(e));
    }
  }

  async function copyDebugJson() {
    if (!ticketSession) return;
    const ok = await copyText(
      JSON.stringify(
        {
          approvalRaw: ticketSession.result.approvalRaw,
          createRideRequest: ticketSession.result.createRideRequest,
          createRaw: ticketSession.result.createRaw,
        },
        null,
        2,
      ),
    );
    setCopiedDebug(ok ? "ok" : "fail");
  }

  async function copyErrorText() {
    const ok = await copyText(homeError);
    setCopiedError(ok ? "ok" : "fail");
  }

  const isRunningProbes = busy === "Running probes…";
  const isSavingZip = busy === "Saving…";

  async function doRunProbes() {
    setDiagError("");
    setDiagSummary("");
    try {
      await runBusy("Running probes…", async () => {
        // Probes bind GPS server-side (approval/search reject 0,0):
        // reuse a fresh/manual fix, otherwise fetch one first.
        const fresh =
          gps.kind === "ready" && Date.now() - gps.fetchedAt < GPS_FRESH_MS
            ? gps.fix
            : gps.kind === "manual"
              ? gps.fix
              : null;
        const fix =
          fresh ??
          savedDepartureFix(profiles[profiles.length - 1]) ??
          (await refreshGps());
        const summary = await platform.diagRunProbes(fix ?? { lat: 0, lon: 0 });
        setDiagSummary(summary);
      });
    } catch (e) {
      setDiagError(errorText(e));
    } finally {
      await loadDiag();
    }
  }

  // Safety net: rescan this process's journal for the last
  // createRide 200 response (it contains journeyQr) and restore
  // that ticket. Only works until the app process restarts.
  async function doRecoverFromJournal() {
    setDiagError("");
    setDiagSummary("");
    try {
      await runBusy("Recovering ticket…", async () => {
        for (const e of [...diagEntries].reverse()) {
          if (!e.message.includes("createRide") || !e.message.includes("200")) continue;
          const m = e.message.match(/"journeyQr"\s*:\s*"([^"]+)"/);
          if (!m) continue;
          const tl = e.message.match(/"TimeLeftForActiveInMs"\s*:\s*(\d+)/);
          const dt = e.message.match(/"date"\s*:\s*"([^"]+)"/);
          const createdLine = [...diagEntries]
            .reverse()
            .find((x) => x.kind === "ticket" && x.message.startsWith("created for "));
          const label = createdLine?.message.slice("created for ".length);
          const profile =
            profiles.find((p) => p.label === label) ??
            profiles[profiles.length - 1];
          if (!profile) {
            throw new Error(
              "no saved bus to attach the recovered ticket to — add one first (Home → Add a bus)",
            );
          }
          const createdAt = dt ? Date.parse(dt[1]) : Date.now();
          const ok = adoptRecoveredTicket(
            profile,
            {
              journeyQr: m[1],
              timeLeftForActiveRide: tl ? Number(tl[1]) : undefined,
              date: dt?.[1],
            },
            Number.isFinite(createdAt) ? createdAt : Date.now(),
            "journal-recovery",
          );
          if (!ok) throw new Error("recovered ticket is already expired");
          setDiagSummary(
            "Active ticket recovered from the log. Home shows it — tap Show ticket.",
          );
          return;
        }
        throw new Error(
          "no created ticket found in the current log (the log resets when the app restarts)",
        );
      });
    } catch (e) {
      setDiagError(errorText(e));
    } finally {
      await loadDiag();
    }
  }

  async function doExportZip() {
    setDiagError("");
    setDiagPath("");
    setCopiedDiag("");
    try {
      await runBusy("Saving…", async () => {
        const path = await platform.diagExportZip(BUILD_STAMP);
        setDiagPath(path);
      });
    } catch (e) {
      setDiagError(errorText(e));
    } finally {
      await loadDiag();
    }
  }

  async function copyDiagJson() {
    const ok = await copyText(JSON.stringify(diagEntries, null, 2));
    setCopiedDiag(ok ? "ok" : "fail");
  }

  function openDiagnostics() {
    setDiagError("");
    diagNoteLine("app", "opened diagnostics");
    setScreen("diagnostics");
    void loadDiag();
  }

  function discardTicket() {
    void platform.clearActiveTicket();
    void platform.hideTicketNotification();
    setTicketSession(null);
    setTicketDiscarded(true);
    setConfirmDiscard(false);
    setCopiedDebug("");
    setScreen("home");
  }

  const trimmedPayload = payload.trim();
  const isPayloadValidated =
    agency !== null && validatedPayload === trimmedPayload;
  const isScanning = busy === "scanning…";
  const isValidating = busy === "validating…";
  const isSaving = busy === "saving…";
  const isCreating = busy === "Creating your ticket…";
  const isOpeningLogin = busy === "Opening browser…";
  const isFinishingLogin = busy === "Finishing log-in…";
  const isLoggingOut = busy === "Logging out…";
  const isDeleting = busy === "deleting…";
  // Create needs a fix only in the srcGPS sense: a manual entry for
  // this ride, or the saved departure stop's coords (synthesized).
  const hasCreateFix =
    gps.kind === "manual" ||
    (selectedProfile ? savedDepartureFix(selectedProfile) !== null : false);
  const confirmHasBlock = selectedProfile
    ? !selectedProfile.boardingPointName?.trim() ||
      !selectedProfile.destinationName?.trim()
    : false;
  const diagKinds = Array.from(new Set(diagEntries.map((e) => e.kind)));
  // Newest first on screen (journal storage stays chronological;
  // same-second entries reverse their insertion order too).
  const filteredDiagEntries = diagEntries
    .filter(
      (e) =>
        (diagKindFilter === "all" || e.kind === diagKindFilter) &&
        (!diagSearch.trim() ||
          e.message.toLowerCase().includes(diagSearch.trim().toLowerCase())),
    )
    .reverse();
  const pickerNeedle = pickerFilter.trim().toLowerCase();
  const filteredPickerRoutes = pickerNeedle
    ? pickerRoutes.filter(
        (r) =>
          r.routeShortName.toLowerCase().includes(pickerNeedle) ||
          (r.departureStation ?? "").toLowerCase().includes(pickerNeedle) ||
          (r.destinationStation ?? "").toLowerCase().includes(pickerNeedle) ||
          (r.nearestStop?.description ?? "").toLowerCase().includes(pickerNeedle),
      )
    : pickerRoutes;

  const activeExpiry =
    ticketSession && !ticketDiscarded
      ? ticketExpiry(ticketSession, now)
      : null;

  const debugJson = ticketSession
    ? JSON.stringify(
        {
          approvalRaw: ticketSession.result.approvalRaw,
          createRideRequest: ticketSession.result.createRideRequest,
          createRaw: ticketSession.result.createRaw,
        },
        null,
        2,
      )
    : "";

  function renderScanError() {
    if (!scanError) return null;
    return (
      <div className="inline-error" role="alert" id="scan-error">
        <p className="error-text selectable">{scanError}</p>
        {isCameraPermissionErrorText(scanError) ? (
          <p className="camera-permission-help">
            In Android{" "}
            <strong>
              Settings → Apps → ZuzuPass → Permissions → Camera
            </strong>
            , allow Camera, then tap Scan QR / EAN-13 again.
          </p>
        ) : null}
      </div>
    );
  }

  function renderPayloadField() {
    return (
      <div className="field">
        <label className="field-label" htmlFor="payload">
          Bus code
        </label>
        <input
          id="payload"
          className="input input-mono"
          value={payload}
          onChange={(e) => onPayloadChange(e.target.value)}
          placeholder="Scan the bus QR, or paste the code"
          inputMode="numeric"
          autoComplete="off"
          spellCheck={false}
          aria-describedby={scanError ? "scan-error" : undefined}
        />
        {isPayloadValidated ? (
          <div className="field-actions">
            <span className="chip-success">
              Code format OK · operator {agency}
            </span>
          </div>
        ) : null}
        {renderScanError()}
      </div>
    );
  }

  function renderManualDisclosure() {
    return (
      <details className="advanced manual-disclosure">
        <summary>Location for this ride (advanced)</summary>
        <div className="advanced-body">
          <div className="row-2">
            <div className="field">
              <label className="field-label" htmlFor="manual-lat">
                Latitude
              </label>
              <input
                id="manual-lat"
                className="input"
                value={manualLat}
                onChange={(e) => {
                  setManualLat(e.target.value);
                  setManualError("");
                }}
                placeholder="lat"
                inputMode="decimal"
                autoComplete="off"
                aria-describedby={manualError ? "manual-error" : undefined}
              />
            </div>
            <div className="field">
              <label className="field-label" htmlFor="manual-lon">
                Longitude
              </label>
              <input
                id="manual-lon"
                className="input"
                value={manualLon}
                onChange={(e) => {
                  setManualLon(e.target.value);
                  setManualError("");
                }}
                placeholder="lon"
                inputMode="decimal"
                autoComplete="off"
                aria-describedby={manualError ? "manual-error" : undefined}
              />
            </div>
          </div>
          {manualError ? (
            <p className="field-error" id="manual-error" role="alert">
              {manualError}
            </p>
          ) : null}
          <button
            type="button"
            className="btn btn-secondary btn-block"
            onClick={useManualLocation}
            disabled={!!busy}
          >
            Use entered location
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-block btn-after-primary"
            onClick={resetManualLocation}
            disabled={!!busy}
          >
            Reset to saved departure stop
          </button>
        </div>
      </details>
    );
  }

  function renderLoginError() {
    if (!loginError) return null;
    return (
      <div className="inline-error" role="alert">
        <p className="error-text selectable">{loginError}</p>
      </div>
    );
  }

  return (
    <div className="app">
      {screen !== "ticket" ? (
      <header className="app-header">
        <div className="header-row">
          <h1 className="app-title">ZuzuPass</h1>
          <button
            type="button"
            className={`pill pill-btn ${loggedIn ? "pill-in" : "pill-out"}`}
            aria-expanded={loggedIn ? accountOpen : undefined}
            onClick={() =>
              loggedIn ? setAccountOpen((o) => !o) : void doLoginStart()
            }
            disabled={!!busy}
          >
            <span className="dot" aria-hidden="true" />
            {loggedIn ? "Logged in" : "Log in"}
          </button>
        </div>
        {loggedIn && accountOpen ? (
          <div className="account-menu">
            <button
              type="button"
              className="btn btn-ghost btn-small"
              onClick={() => setAccountOpen(false)}
              disabled={!!busy}
            >
              Close
            </button>
            <button
              type="button"
              className="btn btn-ghost btn-small"
              onClick={() => void doLogout()}
              disabled={!!busy}
            >
              {isLoggingOut ? "Logging out…" : "Log out"}
            </button>
          </div>
        ) : null}
      </header>
      ) : null}

      {screen === "home" ? (
        <>
          {homeError ? (
            <section className="inline-error home-error-card" role="alert">
              <strong className="error-title">
                Couldn&apos;t load your saved buses
              </strong>
              <p className="error-text selectable">{homeError}</p>
              <div className="error-actions">
                <button
                  type="button"
                  className="btn btn-secondary btn-small"
                  onClick={() => void refresh(true)}
                  disabled={!!busy}
                >
                  Try again
                </button>
                <button
                  type="button"
                  className="btn btn-ghost btn-small"
                  onClick={() => void copyErrorText()}
                >
                  {copiedError === "ok"
                    ? "Copied ✓"
                    : copiedError === "fail"
                      ? "Copy failed — long-press to select"
                      : "Copy error"}
                </button>
              </div>
            </section>
          ) : null}

          {!homeLoading && !loggedIn ? (
            <section className="card login-card" ref={loginCardRef}>
              <h2 className="card-title">Log in</h2>
              <p className="card-sub" id="login-hint">
                Log in with your IDF account to create tickets. You can save
                buses first — logging in is only needed to create a ticket.
                {hasPending ? " A log-in is still open in your browser." : ""}
              </p>
              {loginHintLabel ? (
                <p className="login-hint-note" aria-live="polite">
                  Log in to create a ticket for {loginHintLabel}.
                </p>
              ) : null}
              <button
                type="button"
                ref={loginButtonRef}
                className="btn btn-primary btn-hero btn-block"
                aria-describedby="login-hint"
                onClick={() => void doLoginStart()}
                disabled={!!busy}
              >
                {isOpeningLogin ? "Opening browser…" : "Log in"}
              </button>
              {hasPending ? (
                <>
                  <button
                    type="button"
                    className="btn btn-secondary btn-block btn-after-primary"
                    aria-describedby="login-finish-hint"
                    onClick={() => void doLoginExchange()}
                    disabled={!!busy}
                  >
                    {isFinishingLogin
                      ? "Finishing log-in…"
                      : "I've finished logging in"}
                  </button>
                  <p className="hint" id="login-finish-hint">
                    Only after finishing log-in in the browser.
                  </p>
                </>
              ) : null}
              {renderLoginError()}
            </section>
          ) : null}

          {renderLoginError()}

          {ticketSession && !ticketDiscarded && activeExpiry ? (
            <section
              className={`card active-ticket-card${
                activeExpiry.expired ? " active-ticket-card-expired" : ""
              }`}
            >
              <h2 className="card-title">
                {activeExpiry.expired
                  ? "Ticket expired"
                  : `Active ticket · ${ticketSession.profile.label}`}
              </h2>
              {activeExpiry.expired ? (
                <p className="card-sub">{ticketSession.profile.label}</p>
              ) : (
                <p className="active-countdown">{activeExpiry.value}</p>
              )}
              {ticketSession.qrDataUrl ? (
                <img
                  className="active-qr-thumb"
                  src={ticketSession.qrDataUrl}
                  alt=""
                  aria-hidden="true"
                />
              ) : null}
              <button
                type="button"
                className="btn btn-primary btn-block"
                aria-label={`${
                  activeExpiry.expired ? "View ticket" : "Show ticket"
                } for ${ticketSession.profile.label}`}
                onClick={() => {
                  setConfirmDiscard(false);
                  setScreen("ticket");
                }}
                disabled={!!busy}
              >
                {activeExpiry.expired ? "View ticket" : "Show ticket"}
              </button>
            </section>
          ) : null}

          <section className="section">
            <h2 className="section-title">Saved buses</h2>
            {homeActionError ? (
              <div className="inline-error" role="alert">
                <p className="error-text selectable">{homeActionError}</p>
              </div>
            ) : null}
            {homeLoading ? (
              <p className="section-hint" role="status">
                Loading your buses…
              </p>
            ) : profiles.length === 0 ? (
              <div className="empty-state">
                <p className="empty-text">No buses saved yet.</p>
                <p className="hint">
                  Save a bus once, then create a ticket whenever you ride it.
                </p>
                <button
                  type="button"
                  className="btn btn-secondary btn-block btn-after-primary"
                  onClick={startNewWizard}
                  disabled={!!busy}
                >
                  Add a bus
                </button>
              </div>
            ) : (
              profiles.map((p) => {
                const meta = [
                  p.boardingPointName ? `from ${p.boardingPointName}` : "",
                  p.destinationName ? `to ${p.destinationName}` : "",
                ]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <article
                    className={`profile${
                      highlightedProfileId === p.id ? " profile-highlighted" : ""
                    }`}
                    key={p.id}
                  >
                    <div className="profile-head">
                      {p.routeShortName ? (
                        <span className="route-plate">{p.routeShortName}</span>
                      ) : null}
                      <div className="profile-text">
                        <div className="profile-label">{p.label}</div>
                        {meta ? <div className="profile-meta">{meta}</div> : null}
                        <div className="profile-code">
                          Code {maskedCode(p.payload)}
                        </div>
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-primary btn-block profile-action"
                      aria-label={`Create ticket for ${p.label}`}
                      aria-describedby={
                        !loggedIn && loginHintLabel === p.label
                          ? "login-hint"
                          : undefined
                      }
                      onClick={() => onProfileCreateTap(p)}
                      disabled={!!busy}
                    >
                      Create ticket
                    </button>
                    <div className="profile-actions">
                      <button
                        type="button"
                        className="btn btn-ghost btn-small"
                        aria-label={`Edit ${p.label}`}
                        onClick={() => startEditWizard(p)}
                        disabled={!!busy}
                      >
                        Edit bus
                      </button>
                      {confirmDeleteId !== p.id ? (
                        <button
                          type="button"
                          className="btn btn-danger-quiet"
                          aria-label={`Delete ${p.label}`}
                          onClick={() => setConfirmDeleteId(p.id)}
                          disabled={!!busy}
                        >
                          Delete
                        </button>
                      ) : null}
                    </div>
                    {confirmDeleteId === p.id ? (
                      <div className="confirm-row">
                        <button
                          type="button"
                          className="btn btn-danger-confirm"
                          aria-label={`Confirm delete ${p.label}`}
                          onClick={() => void doDelete(p.id)}
                          disabled={!!busy}
                        >
                          {isDeleting ? "Deleting…" : "Tap again to delete"}
                        </button>
                        <button
                          type="button"
                          className="btn btn-ghost btn-small"
                          aria-label={`Cancel deleting ${p.label}`}
                          onClick={() => setConfirmDeleteId(null)}
                          disabled={!!busy}
                        >
                          Cancel
                        </button>
                      </div>
                    ) : null}
                  </article>
                );
              })
            )}
            {!homeLoading && profiles.length > 0 ? (
              <button
                type="button"
                className="btn btn-secondary btn-block btn-after-primary"
                onClick={startNewWizard}
                disabled={!!busy}
              >
                + Add a bus
              </button>
            ) : null}
          </section>

          <footer className="app-footer-wrap">
            <button
              type="button"
              className="btn btn-secondary btn-block"
              onClick={openDiagnostics}
              disabled={!!busy}
            >
              Diagnostics &amp; send report
            </button>
            <p className="app-footer">ZuzuPass · {BUILD_STAMP}</p>
          </footer>
        </>
      ) : null}

      {screen === "add-scan" ? (
        <section className="screen">
          <button
            type="button"
            className="btn btn-ghost btn-small btn-back"
            onClick={goHome}
            disabled={!!busy}
          >
            ← My buses
          </button>
          <div className="stepbar" aria-hidden="true">
            <span className="done" />
            <span />
          </div>
          <p className="sr-only">Step 1 of 2: bus code</p>
          <h2 className="screen-title">{draftId ? "Edit bus" : "Add a bus"}</h2>
          <p className="section-hint">
            Scan the code on the bus, or choose a photo of it.
          </p>
          <input
            ref={imageInputRef}
            type="file"
            accept="image/*"
            className="sr-only"
            aria-hidden="true"
            tabIndex={-1}
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = "";
              if (f) void doImportImage(f);
            }}
          />

          {!trimmedPayload ? (
            <>
              <button
                type="button"
                className="btn btn-primary btn-hero btn-block"
                aria-describedby="scan-hint"
                onClick={() => void doScan()}
                disabled={!!busy}
              >
                {isScanning ? (
                  <>
                    <span className="spinner" aria-hidden="true" />
                    Scanning…
                  </>
                ) : (
                  "Scan bus code"
                )}
              </button>
              <p className="hint scan-hint" id="scan-hint">
                First tap asks for camera permission.
              </p>
              <button
                type="button"
                className="btn btn-secondary btn-block"
                onClick={() => imageInputRef.current?.click()}
                disabled={!!busy}
              >
                Choose a photo of the bus code
              </button>
              {!showPaste ? renderScanError() : null}
              {scanHint ? (
                <p className="hint" aria-live="polite">
                  {scanHint}
                </p>
              ) : null}
              {showPaste ? (
                renderPayloadField()
              ) : (
                <button
                  type="button"
                  className="btn btn-ghost btn-block"
                  onClick={() => setShowPaste(true)}
                  disabled={!!busy}
                >
                  Paste bus code instead
                </button>
              )}
            </>
          ) : (
            <>
              {showPaste ? (
                renderPayloadField()
              ) : (
                <>
                  <div className="code-summary">
                    <span className="profile-code">
                      Bus code {maskedCode(trimmedPayload)}
                    </span>
                    {isPayloadValidated ? (
                      <span className="chip-success">Code OK</span>
                    ) : null}
                  </div>
                  {renderScanError()}
                </>
              )}
              {scanHint ? (
                <p className="hint" aria-live="polite">
                  {scanHint}
                </p>
              ) : null}
              <button
                type="button"
                className="btn btn-primary btn-hero btn-block"
                onClick={() => void onScanContinue()}
                disabled={!!busy}
              >
                {isValidating ? "Checking code…" : "Continue"}
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-block btn-after-primary"
                onClick={() => void doScan()}
                disabled={!!busy}
              >
                {draftId ? "Scan a different code" : "Scan again"}
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-block btn-after-primary"
                onClick={() => imageInputRef.current?.click()}
                disabled={!!busy}
              >
                Choose a photo instead
              </button>
              {!showPaste ? (
                <button
                  type="button"
                  className="btn btn-ghost btn-block btn-after-primary"
                  onClick={() => setShowPaste(true)}
                  disabled={!!busy}
                >
                  Paste bus code instead
                </button>
              ) : null}
            </>
          )}
        </section>
      ) : null}

      {screen === "add-details" ? (
        <section className="screen">
          <button
            type="button"
            className="btn btn-ghost btn-small btn-back"
            onClick={goHome}
            disabled={!!busy}
          >
            ← My buses
          </button>
          <div className="stepbar" aria-hidden="true">
            <span className="done" />
            <span className="done" />
          </div>
          <p className="sr-only">Step 2 of 2: route and stops</p>
          <h2 className="screen-title">Route &amp; stops</h2>
          <button
            type="button"
            className="btn btn-ghost btn-small"
            onClick={() => setScreen("add-scan")}
            disabled={!!busy}
          >
            Change bus code
          </button>

          <div className="field">
            <label className="field-label" htmlFor="route-filter">
              Find your route
            </label>
            <div className="picker-search-row">
              <input
                id="route-filter"
                className="input"
                value={pickerFilter}
                onChange={(e) => setPickerFilter(e.target.value)}
                placeholder="Filter by line number or station"
                autoComplete="off"
              />
              <button
                type="button"
                className="btn btn-secondary picker-search-btn"
                onClick={() => void doPickerSearch()}
                disabled={!!busy || pickerLoading || !pickerFilter.trim()}
              >
                Search
              </button>
            </div>
            {searchHint ? (
              <p className="hint picker-hint" aria-live="polite">
                {searchHint}
              </p>
            ) : null}
            {pickerLoading ? (
              <p className="hint" role="status">
                Loading routes…
              </p>
            ) : pickerError && pickerRoutes.length === 0 ? (
              <>
                <p className="field-error picker-error" role="alert">
                  {pickerError}
                </p>
                <button
                  type="button"
                  className="btn btn-secondary btn-block"
                  onClick={() => {
                    pickerLoadedRef.current = null;
                    void loadSuggestRoutes();
                  }}
                  disabled={!!busy}
                >
                  Try loading routes again
                </button>
              </>
            ) : filteredPickerRoutes.length === 0 ? (
              <p className="hint" role="status">
                No routes match your filter.
              </p>
            ) : (
              <div className="picker-list">
                {filteredPickerRoutes.map((r, i) => {
                  const isSel =
                    selectedRoute !== null &&
                    sameId(selectedRoute.routeId, r.routeId) &&
                    selectedRoute.routeShortName === r.routeShortName;
                  return (
                    <button
                      key={`${String(r.routeId)}-${r.routeShortName}-${i}`}
                      type="button"
                      className={`picker-route${isSel ? " picker-route-selected" : ""}`}
                      aria-pressed={isSel}
                      aria-label={`Line ${r.routeShortName || "—"}, from ${r.departureStation ?? "—"} to ${r.destinationStation ?? "—"}`}
                      onClick={() => void pickRoute(r)}
                      disabled={!!busy || stopsLoading}
                    >
                      <span className="picker-route-head">
                        <span className="route-plate">
                          {r.routeShortName || "—"}
                        </span>
                        <span className="picker-route-dir">
                          <span className="picker-route-dirmark">To</span>
                          <span className="plaintext">
                            {r.destinationStation ?? "—"}
                          </span>
                        </span>
                      </span>
                      <span className="picker-route-sub">
                        <span className="picker-route-dirmark">From</span>
                        <span className="plaintext">
                          {r.departureStation ?? "—"}
                        </span>
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          {routeStops.length > 0 ? (
            <>
              <div className="field">
                <label className="field-label" htmlFor="boarding-stop">
                  Boarding stop
                </label>
                <select
                  id="boarding-stop"
                  className="input select-input"
                  value={departureStop ? String(departureStop.id) : ""}
                  onChange={(e) => {
                    const stop = routeStops.find(
                      (s) => String(s.id) === e.target.value,
                    );
                    if (stop) applyDepartureStop(stop);
                  }}
                  disabled={!!busy || stopsLoading}
                >
                  <option value="" disabled>
                    Choose a stop
                  </option>
                  {routeStops.map((s, i) => (
                    <option key={String(s.id)} value={String(s.id)}>
                      {s.description}
                      {i === 0 ? " · first stop" : ""}
                    </option>
                  ))}
                </select>
                <p className="hint">Defaults to the first stop.</p>
              </div>
              <div className="field">
                <label className="field-label" htmlFor="destination-stop">
                  Destination stop (get off here)
                </label>
                <select
                  id="destination-stop"
                  className="input select-input"
                  value={destinationStop ? String(destinationStop.id) : ""}
                  onChange={(e) => {
                    const stop = routeStops.find(
                      (s) => String(s.id) === e.target.value,
                    );
                    if (stop) applyDestinationStop(stop);
                  }}
                  disabled={!!busy || stopsLoading}
                >
                  <option value="" disabled>
                    Choose a stop
                  </option>
                  {routeStops.map((s, i) => (
                    <option key={String(s.id)} value={String(s.id)}>
                      {s.description}
                      {i === routeStops.length - 1 ? " · last stop" : ""}
                    </option>
                  ))}
                </select>
                <p className="hint">Defaults to the last stop.</p>
              </div>
            </>
          ) : stopsLoading ? (
            <p className="hint" role="status">
              Loading stops…
            </p>
          ) : selectedRoute && !departureStop ? (
            <div>
              <p className="hint">
                Couldn&apos;t load stops for this route.
              </p>
              <button
                type="button"
                className="btn btn-secondary btn-block btn-after-primary"
                onClick={() => void pickRoute(selectedRoute)}
                disabled={!!busy || stopsLoading}
              >
                Try loading stops again
              </button>
            </div>
          ) : null}
          {stopsError ? (
            <p className="hint picker-hint" role="status">
              {stopsError}
            </p>
          ) : null}

          <div className="row-2">
            <div className="field">
              <label className="field-label" htmlFor="profile-label">
                Name
              </label>
              <input
                id="profile-label"
                className="input"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder="Morning ride home"
                autoComplete="off"
              />
            </div>
            <div className="field">
              <label className="field-label" htmlFor="time-label">
                Time
              </label>
              <input
                id="time-label"
                className="input"
                value={timeLabel}
                onChange={(e) => setTimeLabel(e.target.value)}
                placeholder="07:30"
                autoComplete="off"
                inputMode="numeric"
                aria-describedby="time-hint"
              />
              <p className="hint" id="time-hint">
                Optional — shown in the name
              </p>
            </div>
          </div>

          <div className="card summary-card">
            <div className="review-rows">
              <div className="review-row">
                <span className="review-label">Name</span>
                <span className="review-value">{label.trim() || "—"}</span>
              </div>
              <div className="review-row">
                <span className="review-label">From</span>
                <span className="review-value">{boardingName.trim() || "—"}</span>
              </div>
              <div className="review-row">
                <span className="review-label">To</span>
                <span className="review-value">{destinationName.trim() || "—"}</span>
              </div>
              <div className="review-row">
                <span className="review-label">Bus code</span>
                <span className="review-value selectable">{maskedCode(trimmedPayload)}</span>
              </div>
            </div>
          </div>

          <details className="advanced">
            <summary>Advanced</summary>
            <div className="advanced-body">
              <div className="row-2">
                <div className="field">
                  <label className="field-label" htmlFor="dest-lat">
                    Destination latitude
                  </label>
                  <input
                    id="dest-lat"
                    className="input"
                    aria-describedby="dest-coords-hint"
                    value={destLat}
                    onChange={(e) => setDestLat(e.target.value)}
                    inputMode="decimal"
                    autoComplete="off"
                  />
                </div>
                <div className="field">
                  <label className="field-label" htmlFor="dest-lon">
                    Destination longitude
                  </label>
                  <input
                    id="dest-lon"
                    className="input"
                    aria-describedby="dest-coords-hint"
                    value={destLon}
                    onChange={(e) => setDestLon(e.target.value)}
                    inputMode="decimal"
                    autoComplete="off"
                  />
                </div>
              </div>
              <p className="hint" id="dest-coords-hint">
                {destinationStop
                  ? "From the picked destination stop — editable before saving."
                  : "Default: green terminal, Kfar Saba."}
              </p>
              {selectedRoute ? (
                <p className="hint">
                  Line {selectedRoute.routeShortName || "—"} · Route{" "}
                  {String(selectedRoute.routeId)}
                </p>
              ) : null}
            </div>
          </details>

          {saveError ? (
            <div className="inline-error" role="alert">
              <p className="error-text selectable">{saveError}</p>
            </div>
          ) : null}
          <div className="sticky-action">
            <button
              type="button"
              className="btn btn-primary btn-hero btn-block"
              onClick={() => void doSaveWizard()}
              disabled={
                !!busy ||
                !departureStop ||
                !destinationStop ||
                !boardingName.trim() ||
                !destinationName.trim()
              }
            >
              {isSaving ? "Saving…" : "Save bus"}
            </button>
            {!departureStop || !destinationStop ? (
              <p className="sticky-action-sub">
                Pick a route and both stops to save.
              </p>
            ) : null}
          </div>
          <button
            type="button"
            className="btn btn-ghost btn-block btn-after-primary"
            onClick={() => setScreen("add-scan")}
            disabled={!!busy}
          >
            Back to code
          </button>
        </section>
      ) : null}

      {screen === "create-confirm" && selectedProfile ? (
        <section className="screen">
          <button
            type="button"
            className="btn btn-ghost btn-small btn-back"
            aria-label="Back to saved buses"
            onClick={goHome}
            disabled={isCreating}
          >
            ← My buses
          </button>
          <h2 className="screen-title">Create ticket</h2>

          {confirmHasBlock ? (
            <>
              <div className="inline-error" role="alert">
                <p className="error-text selectable">
                  Add a boarding point before creating a ticket.
                </p>
              </div>
              <button
                type="button"
                className="btn btn-secondary btn-block btn-after-primary"
                onClick={() => startEditWizard(selectedProfile)}
                disabled={isCreating}
              >
                Edit bus details
              </button>
            </>
          ) : (
            <>
              <div className="card summary-card">
                <p className="card-sub">{selectedProfile.label}</p>
                <p className="summary-route">
                  From {selectedProfile.boardingPointName} → To{" "}
                  {selectedProfile.destinationName}
                </p>
                {selectedProfile.routeShortName ? (
                  <p className="card-sub">
                    Line {selectedProfile.routeShortName}
                    {hasId(selectedProfile.routeId)
                      ? ` · Route ${String(selectedProfile.routeId)}`
                      : ""}
                  </p>
                ) : hasId(selectedProfile.routeId) ? (
                  <p className="card-sub">
                    Route {String(selectedProfile.routeId)}
                  </p>
                ) : null}
                <p className="card-sub">
                  {gps.kind === "manual"
                    ? "Using manually entered location for this ride."
                    : "Uses the saved first-stop location — no device location needed."}
                </p>
              </div>

              {confirmValidWarning ? (
                <p className="note-amber" role="status">
                  {confirmValidWarning}
                </p>
              ) : null}

              {confirmStopsLoading && confirmStops.length === 0 ? (
                <p className="hint confirm-stops-note" role="status">
                  Loading stops for this ride…
                </p>
              ) : confirmStops.length > 0 ? (
                <div className="field confirm-dest-field">
                  <label className="field-label" htmlFor="confirm-destination">
                    Get off at (this ride only)
                  </label>
                  <select
                    id="confirm-destination"
                    className="input select-input"
                    value={confirmDestination ? String(confirmDestination.id) : ""}
                    onChange={(e) => {
                      const stop = confirmStops.find(
                        (s) => String(s.id) === e.target.value,
                      );
                      if (stop) setConfirmDestination(stop);
                    }}
                    disabled={isCreating}
                  >
                    <option value="" disabled>
                      Choose a stop
                    </option>
                    {confirmStops.map((s, i) => (
                      <option key={String(s.id)} value={String(s.id)}>
                        {s.description}
                        {i === confirmStops.length - 1 ? " · last stop" : ""}
                      </option>
                    ))}
                  </select>
                  <p className="hint">
                    Defaults to your saved destination. Changing it only
                    affects this ride.
                  </p>
                </div>
              ) : confirmStopsNote ? (
                <p className="hint confirm-stops-note" aria-live="polite">
                  {confirmStopsNote}
                </p>
              ) : null}

              {createError?.kind === "conflict" ? (
                <section className="card error-card" role="alert">
                  <h3 className="card-title">
                    You may already have a ticket for this bus
                  </h3>
                  <p className="card-sub">
                    The server says a ride already exists. Don&apos;t create
                    another one.
                  </p>
                  <button
                    type="button"
                    className="btn btn-primary btn-block"
                    onClick={goHome}
                    disabled={!!busy}
                  >
                    Back to saved buses
                  </button>
                </section>
              ) : null}

              {createError?.kind === "duplicate" ? (
                <section className="card error-card" role="alert">
                  <h3 className="card-title">Ticket already created</h3>
                  <p className="card-sub">{createError.message}</p>
                  {ticketSession && !ticketDiscarded ? (
                    <button
                      type="button"
                      className="btn btn-primary btn-block"
                      onClick={() => setScreen("ticket")}
                      disabled={!!busy}
                    >
                      Show existing ticket
                    </button>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="btn btn-secondary btn-block"
                        onClick={() => void doRecoverActiveRide()}
                        disabled={!!busy}
                      >
                        Recover active ticket from server
                      </button>
                      {recoverFailed ? (
                        <p className="hint">
                          No active ticket could be recovered from the
                          server (it may have expired, or the server
                          doesn&apos;t return the QR for it).
                        </p>
                      ) : (
                        <p className="hint">
                          Looks up your active ride on the server and
                          shows its QR again.
                        </p>
                      )}
                    </>
                  )}
                  <button
                    type="button"
                    className="btn btn-ghost btn-block btn-after-primary"
                    onClick={goHome}
                    disabled={!!busy}
                  >
                    Back to saved buses
                  </button>
                </section>
              ) : null}

              {createError?.kind === "loggedout" ? (
                <section className="card error-card" role="alert">
                  <h3 className="card-title">Log in to create a ticket</h3>
                  <p className="card-sub">
                    Your session is no longer active. Log in, then try again.
                  </p>
                  <button
                    type="button"
                    className="btn btn-primary btn-hero btn-block"
                    onClick={() => void doLoginStart()}
                    disabled={!!busy}
                  >
                    {isOpeningLogin ? "Opening browser…" : "Log in"}
                  </button>
                  {hasPending ? (
                    <button
                      type="button"
                      className="btn btn-secondary btn-block btn-after-primary"
                      onClick={() => void doLoginExchange()}
                      disabled={!!busy}
                    >
                      {isFinishingLogin
                        ? "Finishing log-in…"
                        : "I've finished logging in"}
                    </button>
                  ) : null}
                  {renderLoginError()}
                </section>
              ) : null}

              {createError?.kind === "generic" ? (
                <section className="card error-card" role="alert">
                  <h3 className="card-title">Couldn&apos;t create ticket</h3>
                  <p className="error-text selectable">
                    {createError.message}
                  </p>
                </section>
              ) : null}

              {renderManualDisclosure()}

              {createError?.kind !== "loggedout" &&
              createError?.kind !== "conflict" &&
              createError?.kind !== "duplicate" ? (
                <div className="sticky-action">
                  {isCreating ? (
                    <>
                      <button
                        type="button"
                        className="btn btn-primary btn-hero btn-block"
                        disabled
                      >
                        Creating your ticket…
                      </button>
                      <p className="sticky-action-sub">
                        Getting server approval, then creating the ride.
                        Don&apos;t close the app.
                      </p>
                    </>
                  ) : hasCreateFix ? (
                    <button
                      type="button"
                      className="btn btn-primary btn-hero btn-block"
                      onClick={() => void doCreateTicket()}
                      disabled={!!busy || !loggedIn}
                    >
                      Create ticket
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="btn btn-primary btn-hero btn-block"
                      disabled
                    >
                      Create ticket
                    </button>
                  )}
                </div>
              ) : null}
            </>
          )}
        </section>
      ) : null}

      {screen === "ticket" && ticketSession ? (
        <section className="screen ticket-screen">
          <button
            type="button"
            className="btn btn-ghost btn-small btn-back"
            aria-label="Back to saved buses"
            onClick={() => {
              setConfirmDiscard(false);
              setScreen("home");
            }}
          >
            ← My buses
          </button>

          <div className="ticket-route">
            {ticketSession.profile.label ? (
              <span className="ticket-route-label">
                {ticketSession.profile.label}
              </span>
            ) : null}
            <span className="ticket-route-dir">
              <span className="picker-route-dirmark">To</span>
              <span className="plaintext">
                {ticketSession.profile.destinationName}
              </span>
            </span>
            <span className="ticket-route-sub">
              <span className="picker-route-dirmark">From</span>
              <span className="plaintext">
                {ticketSession.profile.boardingPointName}
              </span>
            </span>
          </div>

          {ticketExpiry(ticketSession, now).expired ? (
            <h2 className="ticket-expired-title">Ticket expired</h2>
          ) : null}

          <div className="ticket-expiry">
            <span className="expiry-label">Time left</span>
            <span
              className={`expiry-value${
                ticketExpiry(ticketSession, now).expired
                  ? " expiry-value-expired"
                  : ""
              }`}
            >
              {ticketExpiry(ticketSession, now).value}
            </span>
            {ticketSession.result.ticket.date &&
            parseTimeLeftSeconds(
              ticketSession.result.ticket.timeLeftForActiveRide,
              ticketSession.createdAt,
            ) !== null ? (
              <span className="expiry-date">
                until{" "}
                {formatExpiryDate(ticketSession.result.ticket.date, now)}
              </span>
            ) : null}
          </div>

          {ticketSession.qrDataUrl ? (
            <div
              className={`qr-wrap ticket-qr-wrap${
                ticketExpiry(ticketSession, now).expired ? " qr-dimmed" : ""
              }`}
            >
              <img
                src={ticketSession.qrDataUrl}
                alt="Ticket QR"
                className="qr-img ticket-qr-img"
              />
            </div>
          ) : qrError ? (
            <div className="qr-wrap ticket-qr-wrap">
              <p className="error-text">Couldn&apos;t draw the QR code.</p>
              <button
                type="button"
                className="btn btn-secondary btn-block btn-after-primary"
                onClick={() => void generateTicketQr(ticketSession)}
                disabled={!!busy}
              >
                Try again
              </button>
            </div>
          ) : (
            <div className="qr-wrap ticket-qr-wrap qr-placeholder">
              <span className="spinner" aria-hidden="true" />
            </div>
          )}
          <p className="qr-hint">Show this to the driver.</p>

          <button
            type="button"
            className="btn btn-secondary btn-block ticket-done"
            onClick={() => {
              setConfirmDiscard(false);
              setScreen("home");
            }}
          >
            Done
          </button>

          {confirmDiscard ? (
            <div className="confirm-row ticket-discard-row">
              <button
                type="button"
                className="btn btn-danger-confirm"
                onClick={discardTicket}
              >
                Tap again to discard
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-small"
                onClick={() => setConfirmDiscard(false)}
              >
                Cancel
              </button>
            </div>
          ) : (
            <button
              type="button"
              className="btn btn-danger-quiet btn-block ticket-discard"
              onClick={() => setConfirmDiscard(true)}
            >
              Discard ticket
            </button>
          )}

          <details className="debug-details developer-details">
            <summary>Developer details</summary>
            <button
              type="button"
              className="btn btn-ghost btn-small"
              onClick={() => void copyDebugJson()}
            >
              {copiedDebug === "ok"
                ? "Debug JSON copied ✓"
                : copiedDebug === "fail"
                  ? "Copy failed — long-press the text below"
                  : "Copy debug JSON"}
            </button>
            <pre className="debug-pre selectable">{debugJson}</pre>
          </details>
        </section>
      ) : null}

      {screen === "diagnostics" ? (
        <section className="screen diagnostics-screen">
          <button
            type="button"
            className="btn btn-ghost btn-small btn-back"
            aria-label="Back to home"
            onClick={goHome}
            disabled={!!busy}
          >
            ← My buses
          </button>
          <h2 className="screen-title">Diagnostics</h2>
          <p className="section-hint">
            Checks and logs from this device, to debug ticket creation.
            Tokens are never included.
          </p>

          {diagError ? (
            <div className="inline-error" role="alert">
              <p className="error-text selectable">{diagError}</p>
            </div>
          ) : null}

          <h3 className="diag-head">Check</h3>
          <button
            type="button"
            className="btn btn-secondary btn-block"
            onClick={() => void doRunProbes()}
            disabled={!!busy}
          >
            {isRunningProbes ? "Running checks…" : "Run API checks"}
          </button>
          <p className="hint">
            Read-only checks against the bus service. Creates no ticket.
          </p>
          {diagSummary ? (
            <div className="card diag-result">
              <p className="diag-summary selectable" role="status">
                {diagSummary}
              </p>
            </div>
          ) : null}

          <h3 className="diag-head">Send a report</h3>
          <button
            type="button"
            className="btn btn-primary btn-block"
            onClick={() => void doExportZip()}
            disabled={!!busy}
          >
            {isSavingZip ? "Saving…" : "Save diagnostics zip"}
          </button>
          {diagPath ? (
            <>
              <p className="diag-path selectable">{diagPath}</p>
              <p className="hint">Send this file back.</p>
            </>
          ) : null}
          <button
            type="button"
            className="btn btn-ghost btn-block btn-after-primary"
            onClick={() => void copyDiagJson()}
            disabled={!!busy || diagEntries.length === 0}
          >
            {copiedDiag === "ok"
              ? "Diagnostics JSON copied ✓"
              : copiedDiag === "fail"
                ? "Copy failed — long-press an entry to select it"
                : "Copy diagnostics JSON"}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-block btn-after-primary"
            onClick={() => void doRecoverFromJournal()}
            disabled={!!busy || diagEntries.length === 0}
          >
            Recover active ticket from log
          </button>
          <p className="hint">
            Rescans this session&apos;s log for the last created
            ticket&apos;s QR (only until the app restarts).
          </p>

          <div className="diag-head-row">
            <h3 className="diag-head">Log</h3>
            <span className="diag-count">
              {filteredDiagEntries.length} of {diagEntries.length}
            </span>
            <button
              type="button"
              className="btn btn-ghost btn-small"
              onClick={() => void loadDiag()}
              disabled={!!busy}
            >
              Refresh
            </button>
          </div>
          {diagEntries.length > 0 ? (
            <>
              <div className="diag-chips" role="group" aria-label="Filter log by kind">
                <button
                  type="button"
                  className={`diag-chip${diagKindFilter === "all" ? " diag-chip-selected" : ""}`}
                  aria-pressed={diagKindFilter === "all"}
                  onClick={() => setDiagKindFilter("all")}
                >
                  All
                </button>
                {diagKinds.map((k) => (
                  <button
                    key={k}
                    type="button"
                    className={`diag-chip${diagKindFilter === k ? " diag-chip-selected" : ""}`}
                    aria-pressed={diagKindFilter === k}
                    onClick={() => setDiagKindFilter(k)}
                  >
                    {k}
                  </button>
                ))}
              </div>
              <input
                className="input diag-search"
                value={diagSearch}
                onChange={(e) => setDiagSearch(e.target.value)}
                placeholder="Search the log"
                aria-label="Search the log"
                autoComplete="off"
              />
            </>
          ) : null}
          {diagEntries.length === 0 ? (
            <p className="hint">
              No diagnostics captured yet — run the checks above or try
              creating a ticket.
            </p>
          ) : filteredDiagEntries.length === 0 ? (
            <p className="hint">No log entries match.</p>
          ) : (
            <div className="diag-log">
              {filteredDiagEntries.map((e, i) => (
                <div className="diag-entry" key={i}>
                  <span className={`diag-kind diag-kind-${e.kind}`}>{e.kind}</span>
                  <span className="diag-time">{diagTime(e.ts)}</span>
                  <p className="diag-message selectable">{e.message}</p>
                </div>
              ))}
            </div>
          )}
        </section>
      ) : null}
    </div>
  );
}
