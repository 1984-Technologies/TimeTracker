import { Activity, Minus, Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type FormEvent, type PointerEvent } from "react";
import { activityCategories as categories, appColor } from "../analytics";
import { InfoTooltip } from "./InfoTooltip";
import { activityTracks, deviceCoverage, firstAfter, inputRates, normalizeInputRates, prepareSamples, smoothInputRate, timelineGrid, trimTimelineRange } from "../timeline";
import type { ActivityInterval, InputSample, TabLabel, TabObservation, UserAction } from "../types";

const tabLabels = ["deep_work", "communication", "distraction", "uncategorized"] as const;
const series = [["Typing", "#126fa6"], ["Clicks", "#c2185b"], ["Movement", "#00a6a6"]] as const;
const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const hourMinute = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const subsecond = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit", minute: "2-digit", second: "2-digit", fractionalSecondDigits: 1,
});
const date = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium", timeStyle: "medium",
});
const peakFormat = new Intl.NumberFormat(undefined, { maximumSignificantDigits: 3 });
const laneTop = { apps: 22, classification: 55, coverage: 88 };
const height = 248;
const baseline = 228;
const emptySamples: InputSample[] = [];
const emptyActions: UserAction[] = [];
const availability = {
  available: ["Online", "#009e73"],
  unavailable: ["Unavailable", "#b42318"],
} satisfies Record<string, [string, string]>;

function windowDuration(milliseconds: number) {
  const seconds = Math.round(milliseconds / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  const remainder = seconds % 60;
  return [hours && `${hours}h`, minutes && `${minutes}m`, remainder && `${remainder}s`]
    .filter(Boolean).join(" ") || "<1s";
}

export function ActivityTimeline({ intervals, inputSamples = emptySamples, actions = emptyActions, rangeStart, rangeEnd, zoomToActivity = false, onCorrectTab, onSetAppRule }: {
  intervals: ActivityInterval[];
  inputSamples?: InputSample[];
  actions?: UserAction[];
  rangeStart: string;
  rangeEnd: string;
  zoomToActivity?: boolean;
  onCorrectTab?: (observation: TabObservation, label: TabLabel | null) => Promise<void>;
  onSetAppRule?: (appId: string, label: TabLabel | null) => Promise<void>;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const overview = useRef<HTMLDivElement>(null);
  const drag = useRef<{ pointer: number; x: number; from: number; moved: boolean } | null>(null);
  const overviewOffset = useRef(0);
  const [plotWidth, setPlotWidth] = useState(0);
  const [cursor, setCursor] = useState<number | null>(null);
  const [selected, setSelected] = useState<number | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const marker = selected ?? cursor;
  const [hidden, setHidden] = useState<ReadonlySet<number>>(new Set());
  const tracks = useMemo(() => activityTracks(intervals), [intervals]);
  const samples = useMemo(() => prepareSamples(inputSamples), [inputSamples]);
  const start = Date.parse(rangeStart);
  // Keep the bin boundaries fixed during hover and advance them when fresh data arrives.
  const end = useMemo(() => Math.min(Date.parse(rangeEnd), Date.now()), [rangeEnd, intervals, inputSamples, actions]);
  const coverage = useMemo(() => deviceCoverage(actions, { from: start, to: end }), [actions, start, end]);
  const [viewport, setViewport] = useState<{ from: number; duration: number } | null>(() => {
    if (!zoomToActivity) return null;
    const trimmed = trimTimelineRange({ from: start, to: end }, [
      ...tracks.details,
      ...samples.ordered,
      ...coverage.filter((item) => item.available),
    ]);
    return trimmed ? { from: trimmed.from, duration: trimmed.to - trimmed.from } : null;
  });
  const span = Math.max(1, end - start);
  const duration = Math.min(viewport?.duration ?? span, span);
  const from = Math.max(start, Math.min(end - duration, viewport?.from ?? start));
  const to = from + duration;
  const zoom = span / duration;
  const rates = useMemo(() => {
    const normalized = normalizeInputRates(inputRates(samples, { from, to }, Math.max(2, Math.ceil(plotWidth))));
    return normalized.map(({ values, max }) => ({
      values: smoothInputRate(values, to - from),
      max,
    }));
  }, [samples, from, to, plotWidth]);
  const visibleApps = useMemo(() => {
    const names = new Set<string>();
    for (let i = firstAfter(tracks.apps, from); i < tracks.apps.length && tracks.apps[i].from < to; i++) {
      const item = tracks.apps[i];
      if (!item.hidden) names.add(item.app?.trim() || "Unknown app");
    }
    return [...names];
  }, [tracks.apps, from, to]);

  function updateViewport(nextFrom: number, nextDuration: number) {
    const size = Math.min(span, Math.max(Math.min(span, 2_000), nextDuration));
    setViewport({ from: Math.max(start, Math.min(end - size, nextFrom)), duration: size });
    setCursor(null);
    setSelected(null);
    setSaveError(null);
  }

  function zoomAt(factor: number, fraction = 1) {
    const size = Math.min(span, Math.max(Math.min(span, 2_000), duration * factor));
    updateViewport(from + (duration - size) * fraction, size);
  }

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    function wheel(event: WheelEvent) {
      if (!element || !(event.ctrlKey || event.metaKey)) return;
      event.preventDefault();
      const rect = element.getBoundingClientRect();
      const fraction = (event.clientX - rect.left) / rect.width;
      const delta = event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 160 : 1);
      zoomAt(Math.exp(Math.min(250, Math.max(-250, delta)) * 0.006), fraction);
    }
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
  });

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    setPlotWidth(element.clientWidth);
    const observer = new ResizeObserver(() => setPlotWidth(element.clientWidth));
    observer.observe(element);
    return () => observer.disconnect();
  }, [end <= start]);

  useEffect(() => {
    const element = canvas.current;
    if (!element || plotWidth <= 0) return;
    function draw(el: HTMLCanvasElement) {
      const context = el.getContext("2d");
      if (!context) return;
      const ctx = context;
      const width = plotWidth;
      const scale = window.devicePixelRatio || 1;
      el.width = width * scale;
      el.height = height * scale;
      ctx.scale(scale, scale);
      const x = (at: number) => (at - from) / duration * width;

      ctx.font = "11px system-ui";
      const { step, ticks } = timelineGrid({ from, to }, width);
      const formatTick = step >= 60_000 ? hourMinute : step >= 1_000 ? time : subsecond;
      for (const tick of ticks) {
        const left = x(tick);
        ctx.strokeStyle = "#dfe5e7";
        ctx.beginPath();
        ctx.moveTo(left, 19);
        ctx.lineTo(left, baseline);
        ctx.stroke();
        const label = formatTick.format(tick);
        const labelLeft = Math.max(0, Math.min(left + 3, width - ctx.measureText(label).width));
        ctx.fillStyle = "#49576a";
        ctx.fillText(label, labelLeft, 13);
      }
      ctx.textAlign = "left";

      function lane<T extends { from: number; to: number }>(
        items: T[], top: number, colorFor: (item: T) => string | undefined,
      ) {
        for (let i = firstAfter(items, from); i < items.length && items[i].from < to; i++) {
          const item = items[i];
          const left = Math.max(0, x(item.from));
          const right = Math.min(width, x(item.to));
          const size = right - left;
          const color = colorFor(item);
          if (!color) continue;
          ctx.fillStyle = color;
          ctx.fillRect(left, top + 23, Math.max(1, size), 4);
        }
      }

      lane(tracks.apps, laneTop.apps, (item) => item.hidden ? undefined : appColor(item.app?.trim() || "Unknown app"));
      lane(tracks.classes, laneTop.classification, (item) => {
        if (item.label === "idle" || (item.label === "uncategorized" && !item.corrected)) return undefined;
        return categories[item.label][1];
      });
      for (let i = firstAfter(tracks.idle, from); i < tracks.idle.length && tracks.idle[i].from < to; i++) {
        const item = tracks.idle[i];
        const left = Math.max(0, x(item.from));
        const right = Math.min(width, x(item.to));
        ctx.save();
        ctx.beginPath();
        ctx.roundRect(left, 21, right - left, 62, 5);
        ctx.clip();
        ctx.fillStyle = "rgba(100, 116, 139, 0.04)";
        ctx.fillRect(left, 21, right - left, 62);
        ctx.strokeStyle = "rgba(100, 116, 139, 0.18)";
        ctx.beginPath();
        for (let line = left - 62; line < right; line += 7) {
          ctx.moveTo(line, 83);
          ctx.lineTo(line + 62, 21);
        }
        ctx.stroke();
        ctx.restore();
      }
      lane(coverage, laneTop.coverage, (item) => item.available ? availability.available[1] : availability.unavailable[1]);

      ctx.font = "10px system-ui";
      for (let step = 0; step <= 2; step++) {
        const y = baseline - step * 41;
        ctx.strokeStyle = "#dfe5e7";
        ctx.beginPath();
        ctx.moveTo(0, y);
        ctx.lineTo(width, y);
        ctx.stroke();
      }
      if (samples.ordered.length === 0) {
        ctx.fillStyle = "#49576a";
        ctx.fillText("No input samples in this range", 36, baseline - 45);
      }
      ctx.lineWidth = 1.6;
      rates.forEach(({ values, max }, index) => {
        if (hidden.has(index) || max === 0) return;
        ctx.strokeStyle = series[index][1];
        ctx.setLineDash(index === 1 ? [6, 3] : index === 2 ? [2, 3] : []);
        ctx.beginPath();
        values.forEach((value, i) => {
          const y = baseline - value * 82;
          const px = i / (values.length - 1) * width;
          if (i === 0) ctx.moveTo(px, y);
          else ctx.lineTo(px, y);
        });
        ctx.stroke();
      });
      ctx.setLineDash([]);
      if (marker !== null && marker >= from && marker <= to) {
        ctx.strokeStyle = "#526875";
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(x(marker), 19);
        ctx.lineTo(x(marker), baseline);
        ctx.stroke();
      }
    }
    draw(element);
  }, [tracks, samples, rates, coverage, hidden, from, to, duration, marker, plotWidth]);

  function dragOverview(event: PointerEvent<HTMLDivElement>, begin = false) {
    const rect = overview.current?.getBoundingClientRect();
    if (!rect?.width) return;
    const at = start + (event.clientX - rect.left) / rect.width * span;
    if (begin) {
      event.currentTarget.setPointerCapture(event.pointerId);
      overviewOffset.current = at >= from && at <= to ? at - from : duration / 2;
    }
    updateViewport(at - overviewOffset.current, duration);
  }

  if (end <= start) return null;

  const at = marker ?? from + duration / 2;
  const device = coverage[firstAfter(coverage, at)];
  const interval = tracks.details[firstAfter(tracks.details, at)];
  const observed = interval && interval.from <= at ? interval : undefined;
  const detail = observed?.label !== "idle" ? observed : undefined;
  const editableTab = detail?.tab_observation;
  const appId = detail?.app?.trim();
  const saveInterval = onCorrectTab && editableTab
    ? (label: TabLabel | null) => onCorrectTab(editableTab, label) : undefined;
  const saveAppRule = onSetAppRule && appId
    ? (label: TabLabel | null) => onSetAppRule(appId, label) : undefined;
  const activity = observed?.corrected_label ?? observed?.label;
  const showCorrectedUncategorized = tracks.classes.some(({ from: begin, to: end, label, corrected }) =>
    label === "uncategorized" && corrected && begin < to && end > from);

  function selectAt(time: number) {
    setSelected(time);
    setSaveError(null);
  }

  async function save(change: () => Promise<void>) {
    if (saving) return;
    setSaving(true);
    setSaveError(null);
    try {
      await change();
    } catch (error) {
      setSaveError(error instanceof Error ? error.message : "Could not save the activity classification");
    } finally {
      setSaving(false);
    }
  }

  function submitClassification(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const label = tabLabels.find((option) => option === new FormData(event.currentTarget).get("label"));
    const submitter = (event.nativeEvent as SubmitEvent).submitter;
    const change = submitter?.getAttribute("value") === "app" ? saveAppRule : saveInterval ?? saveAppRule;
    if (label && change) void save(() => change(label));
  }

  return (
    <section aria-labelledby="activity-timeline-heading" className="mb-6 min-w-0 border-t border-black/10 px-4 py-5 sm:px-6">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-3">
          <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent">
            <Activity className="size-5" aria-hidden="true" />
          </span>
          <div className="flex items-center gap-1.5">
            <h2 id="activity-timeline-heading" className="font-semibold tracking-tight">Activity timeline</h2>
            <InfoTooltip
              title="Activity timeline"
              text="Shows active apps, predicted categories, online coverage, and live keyboard/mouse activity. Click any bar to inspect or correct its category, or scroll/drag to zoom."
            />
          </div>
        </div>
        <div className="flex items-center gap-2 text-sm">
          <button type="button" aria-label="Zoom out" disabled={zoom <= 1} onClick={() => zoomAt(2)} className="rounded-md border border-black/10 p-2 disabled:opacity-35"><Minus className="size-4" /></button>
          <button type="button" onClick={() => { setViewport(null); setCursor(null); }} className="rounded-md px-2 py-1 underline underline-offset-3">Reset zoom</button>
          <button type="button" aria-label="Zoom in" disabled={duration <= 2_000} onClick={() => zoomAt(0.5)} className="rounded-md border border-black/10 p-2 disabled:opacity-35"><Plus className="size-4" /></button>
        </div>
      </div>
      <dl className="mt-4 flex flex-wrap items-baseline gap-x-4 gap-y-1 text-xs tabular-nums text-slate-600">
        <div className="flex gap-1.5">
          <dt>Start</dt>
          <dd><time dateTime={new Date(from).toISOString()}>{date.format(from)}</time></dd>
        </div>
        <div className="flex gap-1.5">
          <dt>End</dt>
          <dd><time dateTime={new Date(to).toISOString()}>{date.format(to)}</time></dd>
        </div>
        <div className="flex gap-1.5">
          <dt>Duration</dt>
          <dd>{windowDuration(duration)}</dd>
        </div>
        <div className="ml-auto flex gap-1.5">
          <dt className="sr-only">Zoom</dt>
          <dd>{zoom.toLocaleString(undefined, { maximumFractionDigits: 1 })}×</dd>
        </div>
      </dl>
      <div ref={overview} aria-label="Timeline overview" className="relative mt-1 h-7 cursor-ew-resize touch-none rounded border border-slate-200 bg-slate-100"
        onPointerDown={(event) => { if (event.button === 0) dragOverview(event, true); }}
        onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) dragOverview(event); }}>
        <div className="pointer-events-none absolute inset-y-0 rounded-sm border border-accent bg-accent/10"
          style={{ left: `${(from - start) / span * 100}%`, width: `${duration / span * 100}%`,
            backgroundImage: "repeating-linear-gradient(135deg, transparent 0 4px, #9bc6de 4px 5px)" }} />
      </div>
      {visibleApps.length > 0 && (
        <ul aria-label="App colors" className="mt-3 flex flex-wrap gap-x-4 gap-y-1.5 text-xs text-slate-700">
          {visibleApps.map((name) => (
            <li key={name} className="inline-flex min-w-0 items-center gap-1.5 break-all">
              <span aria-hidden="true" className="h-1 w-3 shrink-0 rounded-sm" style={{ backgroundColor: appColor(name) }} />
              {name}
            </li>
          ))}
        </ul>
      )}
      <div className="mt-3 flex flex-wrap gap-x-6 gap-y-2 text-xs text-slate-700">
        <ul aria-label="Activity colors" className="flex flex-wrap gap-x-4 gap-y-1.5">
          {[categories.deep_work, categories.communication, categories.distraction,
            ...(showCorrectedUncategorized ? [categories.uncategorized] : [])].map(([label, color]) => (
            <li key={label} className="inline-flex items-center gap-1.5">
              <span aria-hidden="true" className="h-1 w-3 rounded-sm" style={{ backgroundColor: color }} />
              {label}
            </li>
          ))}
          <li className="inline-flex items-center gap-1.5">
            <span aria-hidden="true" className="h-2 w-3 rounded-sm bg-slate-500/[0.04] bg-[repeating-linear-gradient(135deg,transparent_0_2px,#64748b2e_2px_3px)]" />
            Idle
          </li>
        </ul>
        <ul aria-label="Device coverage colors" className="flex flex-wrap gap-x-4 gap-y-1.5">
          {Object.values(availability).map(([label, color]) => (
            <li key={label} className="inline-flex items-center gap-1.5">
              <span aria-hidden="true" className="h-1 w-3 rounded-sm" style={{ backgroundColor: color }} />
              {label}
            </li>
          ))}
        </ul>
      </div>
      <div className="mt-3 flex flex-wrap gap-1 text-xs text-slate-600" aria-label="Input series">
        {series.map(([label, color], index) => (
          <button key={label} type="button" aria-pressed={!hidden.has(index)}
            className={`rounded border border-slate-200 px-2 py-1 ${hidden.has(index) ? "line-through opacity-60" : ""}`}
            onClick={() => setHidden((previous) => {
              const next = new Set(previous);
              if (next.has(index)) next.delete(index);
              else next.add(index);
              return next;
            })}>
            <span aria-hidden="true" className="mr-1.5 inline-block h-[2px] w-3 align-middle" style={{ backgroundColor: color }} />{label}
          </button>
        ))}
      </div>
      <div className="mt-2 grid grid-cols-[5.75rem_minmax(0,1fr)] gap-x-2 rounded-lg border border-slate-200 bg-white p-2 sm:grid-cols-[7rem_minmax(0,1fr)] sm:p-3">
        <div className="relative text-xs text-slate-600">
          <span className="absolute font-medium" style={{ top: laneTop.apps + 4 }}>Apps</span>
          <span className="absolute font-medium" style={{ top: laneTop.classification + 4 }}>Activity</span>
          <span className="absolute font-medium" style={{ top: laneTop.coverage + 4 }}>Device coverage</span>
          <div className="absolute top-[140px] text-[10px] leading-4 tabular-nums">
            <div className="font-medium">Peak / min</div>
            <dl aria-label="Vertical axis maxima">
              {series.map(([label], index) => (
                <div key={label} className="flex items-baseline gap-1" style={{ color: "#000000", opacity: hidden.has(index) ? 0.55 : 1 }}>
                  <dt>{label}</dt>
                  <dd className="font-semibold">{peakFormat.format(rates[index].max)}</dd>
                </div>
              ))}
            </dl>
          </div>
          <span className="absolute tabular-nums" style={{ top: baseline - 8 }}>0</span>
        </div>
        <canvas ref={canvas} tabIndex={0}
          aria-label="Activity and device heartbeat tracks. Drag to pan. Control or Command plus wheel to zoom. Click or press Enter to select an interval. Use arrow keys to pan and plus or minus to zoom."
          style={{ height }}
          className="block w-full min-w-0 cursor-grab touch-pan-y rounded outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent active:cursor-grabbing"
          onKeyDown={(event) => {
            if (event.key === "+" || event.key === "=") zoomAt(0.5);
            else if (event.key === "-") zoomAt(2);
            else if (event.key === "ArrowLeft") updateViewport(from - duration / 4, duration);
            else if (event.key === "ArrowRight") updateViewport(from + duration / 4, duration);
            else if (event.key === "Enter") selectAt(at);
            else if (event.key === "Escape") setSelected(null);
            else return;
            event.preventDefault();
          }}
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            event.currentTarget.setPointerCapture(event.pointerId);
            drag.current = { pointer: event.pointerId, x: event.clientX, from, moved: false };
          }}
          onPointerMove={(event) => {
            const rect = event.currentTarget.getBoundingClientRect();
            if (drag.current?.pointer === event.pointerId) {
              const delta = event.clientX - drag.current.x;
              if (drag.current.moved || Math.abs(delta) >= 4) {
                drag.current.moved = true;
                updateViewport(drag.current.from - delta / rect.width * duration, duration);
              }
            } else {
              setCursor(from + (event.clientX - rect.left) / rect.width * duration);
            }
          }}
          onPointerUp={(event) => {
            if (drag.current?.pointer === event.pointerId && !drag.current.moved) {
              const rect = event.currentTarget.getBoundingClientRect();
              const fraction = (event.clientX - rect.left) / rect.width;
              if (fraction >= 0 && fraction < 1) selectAt(from + fraction * duration);
            }
            drag.current = null;
          }}
          onLostPointerCapture={() => { drag.current = null; }}
          onPointerLeave={() => setCursor(null)} />
      </div>
      <dl aria-label="Interval details" className="mt-3 grid grid-cols-2 gap-x-4 gap-y-2 break-words text-sm text-slate-700 sm:grid-cols-[auto_auto_minmax(0,1fr)_minmax(0,1fr)]">
        <div>
          <dt className="text-xs text-slate-500">Time</dt>
          <dd><time className="font-mono tabular-nums" dateTime={new Date(at).toISOString()}>{time.format(at)}</time></dd>
        </div>
        <div>
          <dt className="text-xs text-slate-500">Device status</dt>
          <dd>{device?.available ? availability.available[0] : availability.unavailable[0]}</dd>
        </div>
        <div>
          <dt className="text-xs text-slate-500">App</dt>
          <dd>{detail?.app?.trim() || "No app recorded"}</dd>
          {detail?.project && <dd className="text-xs text-slate-600">{detail.project}</dd>}
        </div>
        <div>
          <dt className="text-xs text-slate-500">Activity type</dt>
          <dd>{activity ? categories[activity][0] : "No tracked activity"}</dd>
          {detail?.is_idle && <dd className="text-xs text-slate-600">Idle</dd>}
          {detail?.corrected_label ? <dd className="text-xs text-slate-600">Manually corrected</dd>
            : detail?.app_rule_label && <dd className="text-xs text-slate-600">App rule</dd>}
        </div>
      </dl>
      {detail && (saveInterval || saveAppRule) && selected !== null && (
        <form className="mt-2 flex flex-wrap items-center gap-2 text-sm"
          key={`${detail.from}:${detail.label}:${detail.corrected_label}:${detail.app_rule_label}`}
          onSubmit={submitClassification}>
          <span className="break-words font-medium">{detail.tab_title || detail.tab_domain || detail.app || "Activity interval"}</span>
          <label className="flex items-center gap-2">
            Activity
            <select className="rounded border border-slate-300 bg-white px-2 py-1"
              name="label" defaultValue={detail.corrected_label ?? detail.label} disabled={saving}>
              {tabLabels.map((label) => <option key={label} value={label}>{categories[label][0]}</option>)}
            </select>
          </label>
          {saveInterval && (
            <button className="rounded border border-slate-300 px-2 py-1" type="submit" disabled={saving}>
              Save this interval
            </button>
          )}
          {saveAppRule && (
            <button className="rounded border border-slate-300 px-2 py-1" type="submit" value="app" disabled={saving}>
              Apply to all activity in {appId}
            </button>
          )}
          {detail.corrected_label && saveInterval && (
            <button className="rounded px-2 py-1 underline" type="button" disabled={saving}
              onClick={() => { void save(() => saveInterval(null)); }}>Undo interval correction</button>
          )}
          {detail.app_rule_label && saveAppRule && (
            <button className="rounded px-2 py-1 underline" type="button" disabled={saving}
              onClick={() => { void save(() => saveAppRule(null)); }}>Remove app rule</button>
          )}
          {saving && <p role="status">Saving…</p>}
          {saveError && <p role="alert" className="text-[#b42318]">{saveError}</p>}
        </form>
      )}
      {(saveInterval || saveAppRule) && selected === null && (
        <button className="mt-2 text-sm underline" type="button" onClick={() => selectAt(at)}>Edit classification</button>
      )}
    </section>
  );
}
