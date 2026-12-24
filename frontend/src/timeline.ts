import { HEARTBEAT_TIMEOUT_MS } from "./analytics";
import type { ActivityInterval, InputSample, MergedTracks, UserAction } from "./types";

interface Span { from: number; to: number }
type Activity = Span & Omit<ActivityInterval, "start" | "end">;

function join<T extends Span>(items: T[], item: T, same: (a: T, b: T) => boolean) {
  const last = items.at(-1);
  if (last && last.to === item.from && same(last, item)) last.to = item.to;
  else items.push({ ...item });
}

export function activityTracks(intervals: ActivityInterval[], merged?: MergedTracks) {
  const details: Activity[] = intervals.map(({ start, end, ...item }) => ({
    ...item, from: Date.parse(start), to: Date.parse(end),
  }));
  const idle: Span[] = [];
  for (const item of details) {
    if (item.is_idle || item.label === "idle") join(idle, { from: item.from, to: item.to }, () => true);
  }
  const span = <T extends { start: string; end: string }>({ start, end, ...rest }: T) =>
    ({ ...rest, from: Date.parse(start), to: Date.parse(end) });
  const apps = merged ? merged.apps.map(span) : details.map(({ from, to, app, is_idle, label }) =>
    ({ from, to, app, hidden: Boolean((is_idle || label === "idle") && !app) }));
  const classes = merged ? merged.classes.map(span) : details.map(({ from, to, label, corrected_label }) =>
    ({ from, to, label: corrected_label ?? label, corrected: corrected_label !== undefined }));
  return { apps, classes, idle, details };
}

const gridSteps = [100, 1_000, 10_000, 60_000, 600_000, 3_600_000, 10_800_000,
  21_600_000, 43_200_000, 86_400_000, 172_800_000, 604_800_000];

export function timelineGrid({ from, to }: Span, width: number) {
  const targetStep = (to - from) / Math.max(1, width / 104);
  const step = gridSteps.find((candidate) => candidate >= targetStep)
    ?? Math.ceil(targetStep / 604_800_000) * 604_800_000;
  const offsetAt = (at: number) => new Date(at).getTimezoneOffset() * 60_000;
  const ticks: number[] = [];
  let cursor = from;
  while (cursor <= to) {
    const offset = offsetAt(cursor);
    const tick = Math.ceil((cursor - offset) / step) * step + offset;
    if (tick > to) break;
    // An offset change may make this candidate fall between local clock boundaries.
    if ((tick - offsetAt(tick)) % step === 0) ticks.push(tick);
    cursor = tick + 1;
  }
  return { step, ticks };
}

export function firstAfter<T extends Span>(items: T[], time: number) {
  let left = 0;
  let right = items.length;
  while (left < right) {
    const mid = Math.floor((left + right) / 2);
    if (items[mid].to <= time) left = mid + 1;
    else right = mid;
  }
  return left;
}

export function deviceCoverage(actions: UserAction[], range: Span) {
  const spans: (Span & { available: boolean })[] = [];
  if (range.to <= range.from) return spans;

  const heartbeats = actions.filter(({ kind }) => kind === "Heartbeat" ||
    (typeof kind !== "string" && "SensorHeartbeat" in kind))
    .map(({ occurred_at }) => Date.parse(occurred_at))
    .filter((at) => at < range.to && at + HEARTBEAT_TIMEOUT_MS > range.from)
    .sort((a, b) => a - b);

  let end = range.from;
  for (const heartbeat of heartbeats) {
    const from = Math.max(heartbeat, range.from);
    const to = Math.min(heartbeat + HEARTBEAT_TIMEOUT_MS, range.to);
    if (from > end) spans.push({ from: end, to: from, available: false });
    const previous = spans.at(-1);
    if (previous?.available && from <= previous.to) previous.to = Math.max(previous.to, to);
    else spans.push({ from, to, available: true });
    end = to;
  }
  if (end < range.to) spans.push({ from: end, to: range.to, available: false });
  return spans;
}

export function trimTimelineRange(range: Span, spans: Span[]): Span | null {
  let from = range.to;
  let to = range.from;
  for (const span of spans) {
    if (span.to <= range.from || span.from >= range.to || span.to <= span.from) continue;
    from = Math.min(from, Math.max(range.from, span.from));
    to = Math.max(to, Math.min(range.to, span.to));
  }
  return from < to && (from > range.from || to < range.to) ? { from, to } : null;
}

export const inputFields = ["keys", "clicks", "moves"] as const;

export function prepareSamples(samples: InputSample[]) {
  const ordered = samples.filter((sample) => sample.duration_ms > 0).map((sample) => {
    const to = Date.parse(sample.end);
    return { ...sample, from: to - sample.duration_ms, to };
  }).sort((a, b) => a.to - b.to);
  const maxDuration = ordered.reduce((max, sample) => Math.max(max, sample.duration_ms), 0);
  return { ordered, maxDuration };
}

export function inputRates(samples: ReturnType<typeof prepareSamples>, view: Span, bins: number) {
  const duration = (view.to - view.from) / bins;
  const rates = inputFields.map(() => new Float64Array(bins));
  const { ordered, maxDuration } = samples;
  for (let i = firstAfter(ordered, view.from); i < ordered.length; i++) {
    const sample = ordered[i];
    if (sample.to > view.to + maxDuration) break;
    if (sample.from >= view.to) continue;
    const first = Math.max(0, Math.floor((sample.from - view.from) / duration));
    const last = Math.min(bins, Math.ceil((sample.to - view.from) / duration));
    for (let bin = first; bin < last; bin++) {
      const start = view.from + duration * bin;
      const overlap = Math.max(0, Math.min(start + duration, sample.to) - Math.max(start, sample.from));
      inputFields.forEach((field, index) => {
        rates[index][bin] += sample[field] * overlap / sample.duration_ms * 60_000 / duration;
      });
    }
  }
  return rates;
}

export function normalizeInputRates(rates: Float64Array[]) {
  return rates.map((values) => {
    const max = values.reduce((peak, value) => Math.max(peak, value), 0);
    return { max, values: max > 0 ? values.map((value) => value / max) : values };
  });
}

export function smoothInputRate(values: Float64Array, visibleDurationMs: number) {
  // Each doubling of the visible time adds a quarter of a percentage point to the radius.
  const fraction = Math.min(0.025, Math.max(0, Math.log2(visibleDurationMs / 30_000) / 400));
  const radius = Math.round(values.length * fraction);
  if (radius === 0) return values;
  return values.map((_, center) => {
    let sum = 0;
    let weightSum = 0;
    const first = Math.max(0, center - radius);
    const last = Math.min(values.length - 1, center + radius);
    for (let i = first; i <= last; i++) {
      const weight = radius + 1 - Math.abs(i - center);
      sum += values[i] * weight;
      weightSum += weight;
    }
    return sum / weightSum;
  });
}
