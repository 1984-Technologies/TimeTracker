const ROLE_PALETTE = [
  "#126fa6", // accent blue
  "#0d9488", // calm teal
  "#6366f1", // muted indigo
  "#b45309", // warm amber
  "#7c3aed", // soft violet
  "#059669", // sage emerald
] as const;

export const UNASSIGNED_ROLE_COLOR = "#94a3b8";

export function normalizeRoleKey(role: string | null | undefined): string {
  return role?.trim().toLowerCase() ?? "";
}

export function roleColor(role: string | null | undefined): string {
  const key = normalizeRoleKey(role);
  if (!key) return UNASSIGNED_ROLE_COLOR;
  let hash = 0;
  for (let i = 0; i < key.length; i += 1) {
    hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
  }
  return ROLE_PALETTE[hash % ROLE_PALETTE.length];
}

export function formatRelativeDelta(value: number, baseline: number): string | null {
  if (baseline <= 0) return null;
  const pct = Math.round(((value - baseline) / baseline) * 100);
  if (pct === 0) return "on median";
  return `${pct > 0 ? "+" : ""}${pct}%`;
}

export function formatShareDeltaPp(share: number, baselineShare: number): string {
  const pp = Math.round((share - baselineShare) * 100);
  if (pp === 0) return "on median";
  return `${pp > 0 ? "+" : ""}${pp} pp`;
}
