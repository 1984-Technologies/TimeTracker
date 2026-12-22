import type { ActivityInterval } from "./types";

export const DEFAULT_DAY_BOUNDARY = "04:00";

export interface WorkDay {
  start: number;
  end: number;
}

export interface DailyWork extends WorkDay {
  workMs: number;
}

export function recentWorkDays(now: Date, boundary: string): WorkDay[] {
  const [hours, minutes] = boundary.split(":").map(Number);
  const dayStart = (offset: number) => new Date(
    now.getFullYear(), now.getMonth(), now.getDate() + offset, hours, minutes,
  ).getTime();
  const last = now.getTime() < dayStart(0) ? -1 : 0;

  return Array.from({ length: 28 }, (_, index) => {
    const offset = last - 27 + index;
    return { start: dayStart(offset), end: dayStart(offset + 1) };
  });
}

export function dailyWork(days: WorkDay[], intervals: ActivityInterval[]): DailyWork[] {
  const result = days.map((day) => ({ ...day, workMs: 0 }));
  for (const interval of intervals) {
    if (interval.is_idle || interval.label === "idle") continue;
    const start = Date.parse(interval.start);
    const end = Date.parse(interval.end);
    for (const day of result) {
      day.workMs += Math.max(0, Math.min(day.end, end) - Math.max(day.start, start));
    }
  }
  return result;
}
