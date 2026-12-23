import assert from "node:assert/strict";
import { test } from "node:test";
import { DEFAULT_DAY_BOUNDARY, recentWorkDays, workDayOnDate } from "../src/workDays";
import { trimTimelineRange } from "../src/timeline";

const hour = 3_600_000;
const local = (day: number, hours: number, minutes = 0) => new Date(2026, 11, day, hours, minutes).getTime();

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

test("changing the work-day boundary preserves the selected calendar day", () => {
  const original = workDayOnDate(new Date(local(10, 4)), "04:00");
  const changed = workDayOnDate(new Date(original.start), "06:30");
  assert.deepEqual(changed, { start: local(10, 6, 30), end: local(11, 6, 30) });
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
  assert.equal(trimTimelineRange(range, []), null);
  assert.deepEqual(trimTimelineRange(range, [{ from: 20, to: 30 }, { from: 50, to: 60 }]), { from: 20, to: 60 });
  assert.deepEqual(trimTimelineRange(range, [{ from: -10, to: 20 }, { from: 40, to: 110 }]), null);
  assert.deepEqual(trimTimelineRange(range, [{ from: -20, to: -10 }, { from: 100, to: 120 }]), null);
});
