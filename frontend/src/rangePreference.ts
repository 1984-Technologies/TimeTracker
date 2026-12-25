import { DEFAULT_DAY_BOUNDARY } from "./workDays";

export type RangePreset = "today" | "7d" | "28d";

export type StoredTeamRange =
  | { kind: "preset"; preset: RangePreset }
  | { kind: "custom"; start: string; end: string };

const RANGE_STORAGE_KEY = "timetracker.teamRange";
const DAY_START_STORAGE_KEY = "timetracker.dayStart";
const DAY_BOUNDARY_RE = /^([01]\d|2[0-3]):[0-5]\d$/;

interface MinimalStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function getStorage(kind: "sessionStorage" | "localStorage"): MinimalStorage | null {
  try {
    const candidate = (
      globalThis as { sessionStorage?: MinimalStorage; localStorage?: MinimalStorage }
    )[kind];
    return candidate && typeof candidate.getItem === "function" && typeof candidate.setItem === "function"
      ? candidate
      : null;
  } catch {
    return null;
  }
}

function normalizePreset(value: string | null | undefined): RangePreset | null {
  if (value === "today" || value === "7d" || value === "28d") return value;
  if (value === "30d") return "28d";
  return null;
}

export function readDayBoundaryPreference(searchParams: URLSearchParams): string {
  const fromUrl = searchParams.get("dayStart");
  if (fromUrl && DAY_BOUNDARY_RE.test(fromUrl)) return fromUrl;
  const storage = getStorage("localStorage");
  if (storage) {
    try {
      const saved = storage.getItem(DAY_START_STORAGE_KEY);
      if (saved && DAY_BOUNDARY_RE.test(saved)) return saved;
    } catch {
      // Ignore storage access errors in restricted browser modes.
    }
  }
  return DEFAULT_DAY_BOUNDARY;
}

export function saveDayBoundaryPreference(boundary: string): void {
  if (!DAY_BOUNDARY_RE.test(boundary)) return;
  const storage = getStorage("localStorage");
  if (!storage) return;
  try {
    storage.setItem(DAY_START_STORAGE_KEY, boundary);
  } catch {
    // Ignore storage quota or privacy errors.
  }
}

export function parseRangeFromParams(
  searchParams: URLSearchParams,
): { startMs: number; endMs: number } | null {
  const startParam = searchParams.get("start");
  const endParam = searchParams.get("end");
  if (!startParam || !endParam) return null;
  const startMs = Date.parse(startParam);
  const endMs = Date.parse(endParam);
  if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) return null;
  return { startMs, endMs };
}

function parseStoredRange(raw: string | null): StoredTeamRange | null {
  if (!raw) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return null;
    const record = parsed as { kind?: unknown; preset?: unknown; start?: unknown; end?: unknown };
    if (record.kind === "preset" && typeof record.preset === "string") {
      const preset = normalizePreset(record.preset);
      if (preset) return { kind: "preset", preset };
    }
    if (
      record.kind === "custom" &&
      typeof record.start === "string" &&
      typeof record.end === "string"
    ) {
      const startMs = Date.parse(record.start);
      const endMs = Date.parse(record.end);
      if (Number.isFinite(startMs) && Number.isFinite(endMs) && startMs <= endMs) {
        return {
          kind: "custom",
          start: new Date(startMs).toISOString(),
          end: new Date(endMs).toISOString(),
        };
      }
    }
  } catch {
    // Ignore malformed stored values.
  }
  return null;
}

export function readTeamRangePreference(searchParams: URLSearchParams): StoredTeamRange {
  const preset = normalizePreset(searchParams.get("preset"));
  if (preset) {
    return { kind: "preset", preset };
  }
  const fromParams = parseRangeFromParams(searchParams);
  if (fromParams) {
    return {
      kind: "custom",
      start: new Date(fromParams.startMs).toISOString(),
      end: new Date(fromParams.endMs).toISOString(),
    };
  }
  const storage = getStorage("sessionStorage");
  if (storage) {
    try {
      const saved = parseStoredRange(storage.getItem(RANGE_STORAGE_KEY));
      if (saved) return saved;
    } catch {
      // Ignore storage access errors in restricted browser modes.
    }
  }
  return { kind: "preset", preset: "7d" };
}

export function saveTeamRangePreference(value: StoredTeamRange): void {
  const storage = getStorage("sessionStorage");
  if (!storage) return;
  try {
    storage.setItem(RANGE_STORAGE_KEY, JSON.stringify(value));
  } catch {
    // Ignore storage quota or privacy errors.
  }
}
