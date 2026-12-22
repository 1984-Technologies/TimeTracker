import assert from "node:assert/strict";
import { test } from "node:test";
import { dailyWork, DEFAULT_DAY_BOUNDARY, recentWorkDays } from "../src/workDays";
import { trimTimelineRange } from "../src/timeline";
import type { ActivityInterval } from "../src/types";

const hour = 3_600_000;
const local = (day: number, hours: number, minutes = 0) => new Date(2026, 11, day, hours, minutes).getTime();
const interval = (start: number, end: number, label: ActivityInterval["label"] = "deep_work", is_idle = false): ActivityInterval => ({
  start: new Date(start).toISOString(), end: new Date(end).toISOString(), label, is_idle, app: "editor", project: null,
});

test("four weeks include the current local work day and honor the day boundary", () => {
  const before = recentWorkDays(new Date(local(21, 3, 59)), DEFAULT_DAY_BOUNDARY);
  assert.equal(before.length, 28);
  assert.equal(before.at(-1)?.start, local(20, 4));
  assert.equal(before.at(-1)?.end, local(21, 4));
  const after = recentWorkDays(new Date(local(21, 4)), DEFAULT_DAY_BOUNDARY);
  assert.equal(after.at(-1)?.start, local(21, 4));
  assert.equal(after.at(-1)?.end, local(22, 4));
  assert.equal(recentWorkDays(new Date(local(21, 3)), "00:00").at(-1)?.start, local(21, 0));
  assert.equal(recentWorkDays(new Date(local(21, 3)), "03:30").at(-1)?.start, local(20, 3, 30));
  assert.ok(after.every((day, i) => i === 0 || day.start === after[i - 1].end));
});

test("active work is split at the boundary, with idle time excluded and empty days retained", () => {
  const days = recentWorkDays(new Date(local(21, 10)), DEFAULT_DAY_BOUNDARY);
  const work = dailyWork(days, [
    interval(local(20, 23), local(21, 5)),
    interval(local(21, 5), local(21, 8), "uncategorized", true),
    interval(local(21, 8), local(21, 9), "idle"),
    interval(local(21, 9), local(21, 10), "communication"),
    interval(days[0].start - hour, days[0].start + hour),
    interval(days.at(-1)!.end, days.at(-1)!.end + hour),
  ]);
  assert.equal(work[0].workMs, hour);
  assert.ok(work.slice(1, -2).every((day) => day.workMs === 0));
  assert.equal(work.at(-2)?.workMs, 5 * hour);
  assert.equal(work.at(-1)?.workMs, 2 * hour);
});

test("work-day boundaries follow local clocks through daylight saving changes", () => {
  const previousTZ = process.env.TZ;
  process.env.TZ = "Europe/Oslo";
  try {
    const days = recentWorkDays(new Date(2026, 2, 30, 12), DEFAULT_DAY_BOUNDARY);
    assert.equal(days.at(-3)!.end - days.at(-3)!.start, 23 * hour);
    assert.ok(days.every((day) => new Date(day.start).getHours() === 4));
  } finally {
    if (previousTZ === undefined) delete process.env.TZ;
    else process.env.TZ = previousTZ;
  }
});

test("timeline focus drops only the empty edges, clips to the day and preserves internal gaps", () => {
  const range = { from: 0, to: 100 };
  assert.deepEqual(trimTimelineRange(range, [{ from: 20, to: 30 }, { from: 50, to: 60 }]), { from: 20, to: 60 });
  assert.deepEqual(trimTimelineRange(range, [{ from: -10, to: 20 }, { from: 40, to: 110 }]), range);
  assert.deepEqual(trimTimelineRange(range, [{ from: -20, to: -10 }, { from: 100, to: 120 }]), range);
});
