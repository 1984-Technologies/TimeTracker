import type { ActivityLabel, ObservationType, UserAction, UserActionKind } from "./types";

export const HEARTBEAT_TIMEOUT_MS = 90_000;

export const eventKindOptions = [
  { value: "CollectorStarted", label: "Collector started" },
  { value: "CollectorStopped", label: "Collector stopped" },
  { value: "Heartbeat", label: "Heartbeat" },
  { value: "SensorHeartbeat", label: "Sensor heartbeat" },
  { value: "IdleChanged", label: "Idle state changed" },
  { value: "FocusedApplicationChanged", label: "Application changed" },
  { value: "AdapterStatus", label: "Adapter status" },
] as const;

export type EventKindName = (typeof eventKindOptions)[number]["value"];

export function actionKindName(kind: UserActionKind): EventKindName {
  if (typeof kind === "string") return kind;
  if ("SensorHeartbeat" in kind) return "SensorHeartbeat";
  if ("IdleChanged" in kind) return "IdleChanged";
  if ("FocusedApplicationChanged" in kind) return "FocusedApplicationChanged";
  return "AdapterStatus";
}

export function sortActionsNewestFirst(actions: UserAction[]): UserAction[] {
  return [...actions].sort(
    (left, right) => Date.parse(right.occurred_at) - Date.parse(left.occurred_at),
  );
}

export interface SensorStatus {
  observationType: ObservationType;
  adapterId?: string;
  available: boolean;
  reason?: string;
  occurredAt: string;
  deviceId: string;
}

export function deriveSensorStatuses(actions: UserAction[], now?: number): SensorStatus[] {
  const latestByType = new Map<ObservationType, SensorStatus>();

  for (const action of sortActionsNewestFirst(actions)) {
    if (typeof action.kind === "string") continue;
    const recentlySeen = now === undefined || now - Date.parse(action.occurred_at) <= HEARTBEAT_TIMEOUT_MS;
    if ("SensorHeartbeat" in action.kind) {
      const observationType = action.kind.SensorHeartbeat.observation_type;
      if (!latestByType.has(observationType)) {
        latestByType.set(observationType, {
          observationType,
          available: recentlySeen,
          reason: recentlySeen ? undefined : "Heartbeat expired",
          occurredAt: action.occurred_at,
          deviceId: action.device_id,
        });
      }
      continue;
    }
    if (!("AdapterStatus" in action.kind)) continue;
    const adapter = action.kind.AdapterStatus;
    if (latestByType.has(adapter.observation_type)) continue;

    latestByType.set(adapter.observation_type, {
      observationType: adapter.observation_type,
      adapterId: adapter.adapter_id,
      available: adapter.status === "Available" && recentlySeen &&
        (now === undefined || adapter.observation_type !== "BrowserActivity"),
      reason:
        adapter.status === "Available" ? undefined : adapter.status.Unavailable.reason,
      occurredAt: action.occurred_at,
      deviceId: action.device_id,
    });
  }

  return [...latestByType.values()].sort((left, right) =>
    left.observationType.localeCompare(right.observationType),
  );
}

const BUCKET_MS = 15 * 60 * 1000;
export const activityCategories: Record<ActivityLabel, [string, string]> = {
  deep_work: ["Work", "#126fa6"],
  communication: ["Communication", "#c2185b"],
  distraction: ["Distraction", "#00a6a6"],
  uncategorized: ["Uncategorized", "#e64a19"],
  idle: ["Idle", "#e69f00"],
};

export const chartPalette = [
  "#126fa6", "#e69f00", "#009e73", "#7b2cbf", "#d1495b", "#00a4d6",
  "#c2185b", "#729b00", "#5636d3", "#f06243", "#007f78", "#a65724",
  "#00a6a6", "#b85ad9", "#a56a00", "#2878e8", "#d4be00", "#34a853",
  "#e64a19", "#427a16", "#e956a8", "#006a9a", "#ab2447", "#9a4be7",
] as const;

export function appColor(name: string): string {
  const key = name.trim().toLowerCase();
  let hash = 2166136261;
  for (let index = 0; index < key.length; index++) {
    hash = Math.imul(hash ^ key.charCodeAt(index), 16777619);
  }
  return chartPalette[(hash >>> 0) % chartPalette.length];
}

export interface AppSeries {
  key: string;
  appId: string;
  color: string;
  totalMilliseconds: number;
}

export interface AppActivityBucket {
  timestamp: number;
  label: string;
  tooltipLabel: string;
  activeMinutes: number;
  [key: string]: number | string;
}

export interface AppActivityChartData {
  buckets: AppActivityBucket[];
  series: AppSeries[];
  totalActiveMilliseconds: number;
}

function bucketLabels(timestamp: number, rangeMilliseconds: number) {
  const start = new Date(timestamp);
  const end = new Date(timestamp + BUCKET_MS);
  const timeFormatter = new Intl.DateTimeFormat(undefined, {
    hour: "2-digit",
    minute: "2-digit",
  });
  const axisFormatter = new Intl.DateTimeFormat(undefined, {
    ...(rangeMilliseconds > 24 * 60 * 60 * 1000
      ? { month: "short" as const, day: "numeric" as const }
      : {}),
    hour: "2-digit",
    minute: "2-digit",
  });
  const dateFormatter = new Intl.DateTimeFormat(undefined, {
    month: "short",
    day: "numeric",
  });

  return {
    label: axisFormatter.format(start),
    tooltipLabel: `${dateFormatter.format(start)}, ${timeFormatter.format(start)}–${timeFormatter.format(end)}`,
  };
}

export function appActivityChartFromReport(data: import("./types").AppActivity | undefined, rangeStart: string, rangeEnd: string): AppActivityChartData {
  if (!data) return { buckets: [], series: [], totalActiveMilliseconds: 0 };
  const series = Object.entries(data.totals).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([appId, totalMilliseconds], index) => ({ key: `app${index}`, appId, color: appColor(appId), totalMilliseconds }));
  const byApp = new Map(series.map((item) => [item.appId, item]));
  const rangeMilliseconds = Date.parse(rangeEnd) - Date.parse(rangeStart);
  const byBucket = new Map(data.buckets.map((bucket) => [bucket.start_ms, bucket.durations_ms]));
  const start = Date.parse(rangeStart), end = Date.parse(rangeEnd);
  const timestamps: number[] = [];
  if (Number.isFinite(start) && Number.isFinite(end)) {
    for (let at = Math.floor(start / BUCKET_MS) * BUCKET_MS; at < end; at += BUCKET_MS) timestamps.push(at);
  }
  const buckets = timestamps.map((start_ms) => {
    const durations_ms = byBucket.get(start_ms) ?? {};
    const total = Object.values(durations_ms).reduce((sum, value) => sum + value, 0);
    const bucket: AppActivityBucket = { timestamp: start_ms, ...bucketLabels(start_ms, rangeMilliseconds), activeMinutes: total / 60_000 };
    for (const [appId, duration] of Object.entries(durations_ms)) {
      const item = byApp.get(appId);
      if (item && total > 0) bucket[item.key] = duration / total * 100;
    }
    return bucket;
  });
  return { buckets, series, totalActiveMilliseconds: series.reduce((sum, item) => sum + item.totalMilliseconds, 0) };
}

export function buildAppActivityChart(
  actions: UserAction[],
  rangeStart: string,
  rangeEnd: string,
): AppActivityChartData {
  const start = Date.parse(rangeStart);
  const end = Date.parse(rangeEnd);

  if (!Number.isFinite(start) || !Number.isFinite(end) || start >= end) {
    return { buckets: [], series: [], totalActiveMilliseconds: 0 };
  }

  const firstBucket = Math.floor(start / BUCKET_MS) * BUCKET_MS;
  const bucketDurations = new Map<number, Map<string, number>>();
  for (let timestamp = firstBucket; timestamp < end; timestamp += BUCKET_MS) {
    bucketDurations.set(timestamp, new Map());
  }

  const appTotals = new Map<string, number>();
  const actionsByDevice = new Map<string, UserAction[]>();
  for (const action of actions) {
    const timestamp = Date.parse(action.occurred_at);
    if (timestamp < start || timestamp > end) continue;
    const list = actionsByDevice.get(action.device_id);
    if (list) list.push(action);
    else actionsByDevice.set(action.device_id, [action]);
  }

  interface ActiveAppSpan {
    start: number;
    end: number;
    appId: string;
  }

  const allSpans: ActiveAppSpan[] = [];
  for (const deviceActions of actionsByDevice.values()) {
    deviceActions.sort(
      (left, right) => Date.parse(left.occurred_at) - Date.parse(right.occurred_at),
    );

    let cursor = start;
    let activeApp: string | null = null;
    let idle = false;
    let collectorRunning = true;

    for (const action of deviceActions) {
      const timestamp = Math.min(end, Math.max(start, Date.parse(action.occurred_at)));
      if (activeApp && !idle && collectorRunning && timestamp > cursor) {
        allSpans.push({ start: cursor, end: timestamp, appId: activeApp });
      }
      cursor = timestamp;

      if (action.kind === "CollectorStarted") {
        collectorRunning = true;
      } else if (action.kind === "CollectorStopped") {
        collectorRunning = false;
        activeApp = null;
      } else if (typeof action.kind !== "string" && "IdleChanged" in action.kind) {
        idle = action.kind.IdleChanged.idle;
      } else if (
        typeof action.kind !== "string" &&
        "FocusedApplicationChanged" in action.kind
      ) {
        activeApp = action.kind.FocusedApplicationChanged.app_id;
      }
    }

    if (activeApp && !idle && collectorRunning && cursor < end) {
      allSpans.push({ start: cursor, end, appId: activeApp });
    }
  }

  // Sweep-line union across devices so overlapping active time is not double-counted.
  const boundaries = [...new Set(allSpans.flatMap((span) => [span.start, span.end]))].sort(
    (left, right) => left - right,
  );
  for (let i = 0; i < boundaries.length - 1; i++) {
    const sliceStart = boundaries[i];
    const sliceEnd = boundaries[i + 1];
    if (sliceStart >= sliceEnd) continue;

    const activeApps = new Set<string>();
    for (const span of allSpans) {
      if (span.start <= sliceStart && span.end >= sliceEnd) {
        activeApps.add(span.appId);
      }
    }
    if (activeApps.size === 0) continue;

    const share = (sliceEnd - sliceStart) / activeApps.size;
    for (const appId of activeApps) {
      const sliceDurationStart = sliceStart;
      let cursor = sliceDurationStart;
      while (cursor < sliceEnd) {
        const bucketStart = Math.floor(cursor / BUCKET_MS) * BUCKET_MS;
        const segmentEnd = Math.min(sliceEnd, bucketStart + BUCKET_MS);
        const fraction = (segmentEnd - cursor) / (sliceEnd - sliceStart);
        const duration = share * fraction;
        const durations = bucketDurations.get(bucketStart);
        if (durations) {
          durations.set(appId, (durations.get(appId) ?? 0) + duration);
          appTotals.set(appId, (appTotals.get(appId) ?? 0) + duration);
        }
        cursor = segmentEnd;
      }
    }
  }

  const series = [...appTotals.entries()]
    .sort((left, right) => right[1] - left[1])
    .map(([appId, totalMilliseconds], index) => ({
      key: `app${index}`,
      appId,
      color: appColor(appId),
      totalMilliseconds,
    }));
  const seriesByApp = new Map(series.map((item) => [item.appId, item]));
  const rangeMilliseconds = end - start;

  const buckets = [...bucketDurations.entries()].map(([timestamp, durations]) => {
    const total = [...durations.values()].reduce((sum, duration) => sum + duration, 0);
    const labels = bucketLabels(timestamp, rangeMilliseconds);
    const bucket: AppActivityBucket = {
      timestamp,
      label: labels.label,
      tooltipLabel: labels.tooltipLabel,
      activeMinutes: total / 60_000,
    };

    for (const [appId, duration] of durations) {
      const item = seriesByApp.get(appId);
      if (item && total > 0) bucket[item.key] = (duration / total) * 100;
    }

    return bucket;
  });

  return {
    buckets,
    series,
    totalActiveMilliseconds: [...appTotals.values()].reduce(
      (sum, duration) => sum + duration,
      0,
    ),
  };
}

export function formatDuration(milliseconds: number): string {
  const totalMinutes = Math.round(milliseconds / 60_000);
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours === 0) return `${minutes}m`;
  return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
}
