export const DEFAULT_DAY_BOUNDARY = "04:00";

export interface WorkDay {
  start: number;
  end: number;
}

export interface DailyWork extends WorkDay {
  workMs: number;
}

export function workDayOnDate(date: Date, boundary: string): WorkDay {
  const [hours, minutes] = boundary.split(":").map(Number);
  const dayStart = (offset: number) => new Date(
    date.getFullYear(), date.getMonth(), date.getDate() + offset, hours, minutes,
  ).getTime();
  return { start: dayStart(0), end: dayStart(1) };
}

export function recentWorkDays(now: Date, boundary: string): WorkDay[] {
  const last = now.getTime() < workDayOnDate(now, boundary).start ? -1 : 0;

  return Array.from({ length: 28 }, (_, index) => {
    const offset = last - 27 + index;
    return workDayOnDate(new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset), boundary);
  });
}
