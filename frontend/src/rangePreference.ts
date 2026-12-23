export type RangePreset = "today" | "7d" | "30d";

export type StoredTeamRange =
  | { kind: "preset"; preset: RangePreset }
  | { kind: "custom"; start: string; end: string };

const STORAGE_KEY = "timetracker.teamRange";

interface MinimalStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function getSessionStorage(): MinimalStorage | null {
  try {
    const candidate = (globalThis as { sessionStorage?: MinimalStorage }).sessionStorage;
    return candidate && typeof candidate.getItem === "function" && typeof candidate.setItem === "function"
      ? candidate
      : null;
  } catch {
    return null;
  }
}

function isRangePreset(value: string | null | undefined): value is RangePreset {
  return value === "today" || value === "7d" || value === "30d";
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
    if (record.kind === "preset" && typeof record.preset === "string" && isRangePreset(record.preset)) {
      return { kind: "preset", preset: record.preset };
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
  const presetParam = searchParams.get("preset");
  if (isRangePreset(presetParam)) {
    return { kind: "preset", preset: presetParam };
  }
  const fromParams = parseRangeFromParams(searchParams);
  if (fromParams) {
    return {
      kind: "custom",
      start: new Date(fromParams.startMs).toISOString(),
      end: new Date(fromParams.endMs).toISOString(),
    };
  }
  const storage = getSessionStorage();
  if (storage) {
    try {
      const saved = parseStoredRange(storage.getItem(STORAGE_KEY));
      if (saved) return saved;
    } catch {
      // Ignore storage access errors in restricted browser modes.
    }
  }
  return { kind: "preset", preset: "7d" };
}

export function saveTeamRangePreference(value: StoredTeamRange): void {
  const storage = getSessionStorage();
  if (!storage) return;
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify(value));
  } catch {
    // Ignore storage quota or privacy errors.
  }
}
