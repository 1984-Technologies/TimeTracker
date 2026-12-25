import type { ClassifierMode } from "./types";

const STORAGE_KEY = "timetracker.classifier";

interface MinimalStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function getStorage(): MinimalStorage | null {
  try {
    const candidate = (globalThis as { localStorage?: MinimalStorage }).localStorage;
    return candidate && typeof candidate.getItem === "function" && typeof candidate.setItem === "function"
      ? candidate
      : null;
  } catch {
    return null;
  }
}

function isClassifierMode(value: string | null | undefined): value is ClassifierMode {
  return value === "embeddings" || value === "rules";
}

export function readClassifierPreference(searchParams: URLSearchParams): ClassifierMode {
  const fromUrl = searchParams.get("classifier");
  if (isClassifierMode(fromUrl)) return fromUrl;
  const storage = getStorage();
  if (storage) {
    try {
      const saved = storage.getItem(STORAGE_KEY);
      if (isClassifierMode(saved)) return saved;
    } catch {
      // Ignore storage access errors in restricted browser modes.
    }
  }
  return "embeddings";
}

export function saveClassifierPreference(mode: ClassifierMode): void {
  const storage = getStorage();
  if (!storage) return;
  try {
    storage.setItem(STORAGE_KEY, mode);
  } catch {
    // Ignore storage quota or privacy errors.
  }
}
