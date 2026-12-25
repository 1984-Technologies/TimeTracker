import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  CalendarRange,
  Clock,
} from "lucide-react";
import { lazy, Suspense, useMemo, useRef, useState, type FormEvent } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import {
  getDailyWork,
  getUserActions,
  getUserAnalytics,
  getUserRoleBenchmark,
  getUsers,
  setAppRule,
  setTabCorrection,
  updateUserRole,
} from "../api";
import { HEARTBEAT_TIMEOUT_MS, sortActionsNewestFirst } from "../analytics";
import { readClassifierPreference, saveClassifierPreference } from "../classifierPreference";
import { ActivityTimeline } from "../components/ActivityTimeline";
import { AnalyticsConfidence, AnalyticsOverview, AnalyticsSummary } from "../components/AnalyticsOverview";
import { DailyWorkChart } from "../components/DailyWorkChart";
import { ErrorState, LoadingState } from "../components/Feedback";
import { RoleBadge } from "../components/RoleBadge";
import { SensorStatusGrid } from "../components/SensorStatusGrid";
import { toDateTimeLocal } from "../lib";
import {
  parseRangeFromParams,
  readDayBoundaryPreference,
  saveDayBoundaryPreference,
} from "../rangePreference";
import { normalizeRoleKey } from "../roles";
import type { ClassifierMode } from "../types";
import { DEFAULT_DAY_BOUNDARY, recentWorkDays, workDayOnDate, type WorkDay } from "../workDays";

const AppActivityChart = lazy(() =>
  import("../components/AppActivityChart").then((module) => ({
    default: module.AppActivityChart,
  })),
);

function dayRange(day: WorkDay) {
  return {
    start: toDateTimeLocal(new Date(day.start)),
    end: toDateTimeLocal(new Date(day.end)),
  };
}

export function UserPage() {
  const { userId = "" } = useParams();
  const queryClient = useQueryClient();
  const [searchParams, setSearchParams] = useSearchParams();
  const classifier: ClassifierMode = readClassifierPreference(searchParams);
  const boundary = readDayBoundaryPreference(searchParams);
  const workDays = recentWorkDays(new Date(), boundary);
  const currentDay = workDays[workDays.length - 1];
  const initialRange = (() => {
    const parsed = parseRangeFromParams(searchParams);
    if (parsed) {
      const matchedDay = workDays.find(
        (day) =>
          Math.abs(day.start - parsed.startMs) < 60_000 &&
          Math.abs(day.end - parsed.endMs) < 60_000,
      );
      return {
        dayStart: matchedDay?.start ?? null,
        range: {
          start: toDateTimeLocal(new Date(parsed.startMs)),
          end: toDateTimeLocal(new Date(parsed.endMs)),
        },
      };
    }
    return { dayStart: currentDay.start, range: dayRange(currentDay) };
  })();
  const [draftRange, setDraftRange] = useState(() => initialRange.range);
  const [range, setRange] = useState(() => initialRange.range);
  const [dayFocus, setDayFocus] = useState<{ start: number; revision: number } | null>(() =>
    initialRange.dayStart !== null ? { start: initialRange.dayStart, revision: 1 } : null,
  );
  const pageRef = useRef<HTMLElement>(null);
  const [loadingMinHeight, setLoadingMinHeight] = useState(0);
  const dayBoundaries = [...workDays.map((day) => day.start), currentDay.end];
  const [excludedDevices, setExcludedDevices] = useState<Set<string>>(() => new Set());
  const appliedRange = useMemo(
    () => ({
      start: new Date(range.start).toISOString(),
      end: new Date(range.end).toISOString(),
    }),
    [range],
  );

  const users = useQuery({
    queryKey: ["users"],
    queryFn: ({ signal }) => getUsers(signal),
  });
  const actions = useQuery({
    queryKey: ["actions", userId, appliedRange.start, appliedRange.end],
    queryFn: ({ signal }) => getUserActions(userId, {
      start: new Date(Date.parse(appliedRange.start) - HEARTBEAT_TIMEOUT_MS).toISOString(),
      end: appliedRange.end,
    }, signal),
    // Keep the device controls in place while the requested day's data loads.
    placeholderData: (previous, query) => query?.queryKey[1] === userId ? previous : undefined,
    enabled: Boolean(userId),
  });

  const liveSensors = useQuery({
    queryKey: ["live-sensors", userId],
    queryFn: ({ signal }) => {
      const now = Date.now();
      return getUserActions(userId, {
        start: new Date(now - 120_000).toISOString(),
        end: new Date(now).toISOString(),
      }, signal);
    },
    enabled: Boolean(userId),
    refetchInterval: 15_000,
  });

  const excludedDeviceIds = useMemo(
    () => [...excludedDevices].sort(),
    [excludedDevices],
  );

  const analytics = useQuery({
    queryKey: ["analytics", userId, appliedRange.start, appliedRange.end, classifier, excludedDeviceIds],
    queryFn: ({ signal }) =>
      getUserAnalytics(userId, { ...appliedRange, excludeDeviceIds: excludedDeviceIds }, classifier, signal),
    enabled: Boolean(userId),
  });

  const history = useQuery({
    queryKey: ["daily-work", userId, dayBoundaries, excludedDeviceIds],
    queryFn: ({ signal }) => getDailyWork(userId, dayBoundaries, excludedDeviceIds, signal),
    enabled: Boolean(userId),
  });

  const user = users.data?.find((candidate) => candidate.id === userId);
  const roleSuggestions = useMemo(() => {
    const map = new Map<string, string>();
    for (const candidate of users.data ?? []) {
      const trimmed = candidate.role?.trim();
      if (trimmed) {
        const key = normalizeRoleKey(trimmed);
        if (!map.has(key)) map.set(key, trimmed);
      }
    }
    return [...map.values()].sort((a, b) => a.localeCompare(b));
  }, [users.data]);

  const roleBenchmark = useQuery({
    queryKey: ["role-benchmark", userId, appliedRange.start, appliedRange.end, classifier],
    queryFn: ({ signal }) => getUserRoleBenchmark(userId, appliedRange, classifier, signal),
    placeholderData: (previous, query) => query?.queryKey[1] === userId ? previous : undefined,
    enabled: Boolean(userId && user?.role),
  });
  const orderedActions = useMemo(
    () => sortActionsNewestFirst(actions.data ?? []),
    [actions.data],
  );
  const devices = useMemo(
    () => [...new Set(orderedActions.map((action) => action.device_id))],
    [orderedActions],
  );
  const sourceActions = useMemo(
    () => orderedActions.filter((action) => !excludedDevices.has(action.device_id)),
    [orderedActions, excludedDevices],
  );
  function syncRangeUrl(nextRange: { start: string; end: string }) {
    const startMs = Date.parse(nextRange.start);
    const endMs = Date.parse(nextRange.end);
    if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) return;
    setSearchParams(
      (previous) => {
        const next = new URLSearchParams(previous);
        next.set("start", new Date(startMs).toISOString());
        next.set("end", new Date(endMs).toISOString());
        return next;
      },
      { replace: true },
    );
  }

  function applyRange(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const startMs = Date.parse(draftRange.start);
    const endMs = Date.parse(draftRange.end);
    if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) return;
    setDayFocus(null);
    setRange(draftRange);
    syncRangeUrl(draftRange);
  }

  function jumpToNow() {
    setDayFocus(null);
    const now = toDateTimeLocal(new Date());
    const next = {
      start: draftRange.start <= now ? draftRange.start : now,
      end: now,
    };
    setDraftRange(next);
    setRange(next);
    syncRangeUrl(next);
  }

  function focusDay(day: WorkDay) {
    const next = dayRange(day);
    setLoadingMinHeight(pageRef.current?.getBoundingClientRect().height ?? 0);
    setDayFocus((current) => ({ start: day.start, revision: (current?.revision ?? 0) + 1 }));
    setDraftRange(next);
    setRange(next);
    syncRangeUrl(next);
  }

  const actionsLoading = actions.isPending || actions.isPlaceholderData;
  const rangeLoading = actionsLoading || analytics.isPending;

  return (
    <section
      ref={pageRef}
      style={rangeLoading && loadingMinHeight > 0 ? { minHeight: loadingMinHeight } : undefined}
    >
      <Link
        to="/"
        className="mb-7 inline-flex items-center gap-2 text-sm font-medium text-slate-500 transition-colors hover:text-ink"
      >
        <ArrowLeft className="size-4" aria-hidden="true" />
        All users
      </Link>

      <div className="mb-7 flex flex-col gap-5">
        <div className="w-full">
          <div>
            <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
              <div className="flex flex-wrap items-center gap-3">
                <h1 className="text-3xl font-semibold tracking-[-0.04em] sm:text-4xl">
                  {users.isPending ? "Loading user…" : user?.name ?? "Unknown user"}
                </h1>
                {user && (
                  <RoleBadge
                    role={user.role}
                    suggestions={roleSuggestions}
                    editable
                    onSave={async (nextRole) => {
                      await updateUserRole(userId, nextRole);
                      await Promise.all([
                        queryClient.invalidateQueries({ queryKey: ["users"] }),
                        queryClient.invalidateQueries({ queryKey: ["team-overview"] }),
                        queryClient.invalidateQueries({ queryKey: ["role-benchmark"] }),
                      ]);
                    }}
                  />
                )}
              </div>
              {analytics.isSuccess && <AnalyticsConfidence report={analytics.data} />}
            </div>
            <p className="mt-2 font-mono text-xs text-slate-400">{userId}</p>
            {actions.isSuccess && (
          <div className="relative z-20 mt-4">
            <h2 className="text-sm font-semibold">Devices</h2>
            <ul className="mt-3 divide-y divide-black/5">
              {devices.map((deviceId) => (
                <li key={deviceId} className="flex flex-col items-stretch justify-between gap-3 py-3 min-[560px]:flex-row min-[560px]:items-center">
                  <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3">
                    <input
                      type="checkbox"
                      checked={!excludedDevices.has(deviceId)}
                      onChange={() => setExcludedDevices((current) => {
                        const next = new Set(current);
                        if (next.has(deviceId)) next.delete(deviceId);
                        else next.add(deviceId);
                        return next;
                      })}
                      className="size-4 shrink-0 accent-accent"
                    />
                    <span className="break-all font-mono text-xs text-slate-600">{deviceId}</span>
                  </label>
                  <SensorStatusGrid
                    actions={[...(liveSensors.data ?? []), ...orderedActions].filter((action) => action.device_id === deviceId)}
                    now={Date.now()}
                    compact
                  />
                </li>
              ))}
            </ul>
            {devices.length === 0 && <p className="mt-2 text-sm text-slate-500">No devices in this time range</p>}
          </div>
            )}
          </div>
        </div>

        <form
          onSubmit={applyRange}
          className="flex flex-col gap-3 border-t border-black/10 p-3 sm:flex-row sm:items-end"
        >
          <label className="block">
            <span className="mb-1.5 block text-xs font-medium text-slate-500">From</span>
            <input
              type="datetime-local"
              value={draftRange.start}
              max={draftRange.end}
              onChange={(event) =>
                setDraftRange((current) => ({ ...current, start: event.target.value }))
              }
              required
              className="w-full rounded-xl border border-slate-200 bg-white px-3 py-2 text-sm outline-none transition focus:border-accent focus:ring-2 focus:ring-accent/10"
            />
          </label>
          <label className="block">
            <span className="mb-1.5 block text-xs font-medium text-slate-500">To</span>
            <input
              type="datetime-local"
              value={draftRange.end}
              min={draftRange.start}
              onChange={(event) =>
                setDraftRange((current) => ({ ...current, end: event.target.value }))
              }
              required
              className="w-full rounded-xl border border-slate-200 bg-white px-3 py-2 text-sm outline-none transition focus:border-accent focus:ring-2 focus:ring-accent/10"
            />
          </label>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={jumpToNow}
              className="inline-flex items-center justify-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm font-medium text-slate-700 transition hover:border-slate-300 hover:bg-slate-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              <Clock className="size-4 text-slate-500" aria-hidden="true" />
              Now
            </button>
            <button
              type="submit"
              className="inline-flex items-center justify-center gap-2 rounded-xl bg-heading px-4 py-2.5 text-sm font-medium text-white transition hover:bg-[#103653] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              <CalendarRange className="size-4" aria-hidden="true" />
              Apply
            </button>
          </div>
        </form>
      </div>

      {(analytics.isPending || analytics.isSuccess) && (
        <AnalyticsSummary
          report={analytics.data}
          roleBenchmark={roleBenchmark.data?.benchmark ?? null}
          benchmarkPending={roleBenchmark.isPlaceholderData}
        />
      )}

      <DailyWorkChart
        days={workDays.map((day, index) => ({ ...day, workMs: history.data?.[index] ?? 0 }))}
        boundary={boundary}
        onBoundaryChange={(value) => {
          saveDayBoundaryPreference(value);
          const selectedDay = dayFocus?.start === currentDay.start
            ? recentWorkDays(new Date(), value).at(-1)
            : dayFocus && workDayOnDate(new Date(dayFocus.start), value);
          const nextRange = selectedDay ? dayRange(selectedDay) : null;

          if (selectedDay && nextRange) {
            const start = selectedDay.start;
            setDayFocus((current) => ({ start, revision: (current?.revision ?? 0) + 1 }));
            setDraftRange(nextRange);
            setRange(nextRange);
          }

          setSearchParams((previous) => {
            const next = new URLSearchParams(previous);
            if (value === DEFAULT_DAY_BOUNDARY) next.delete("dayStart");
            else next.set("dayStart", value);
            if (nextRange) {
              next.set("start", new Date(nextRange.start).toISOString());
              next.set("end", new Date(nextRange.end).toISOString());
            }
            return next;
          }, { replace: true });
        }}
        selectedDay={dayFocus?.start ?? null}
        onSelectDay={focusDay}
        pending={history.isPending}
        error={history.error}
      />

      {actionsLoading ? (
        <div className="overflow-hidden border-t border-black/10">
          <LoadingState label="Loading activity…" />
        </div>
      ) : actions.isError ? (
        <div className="overflow-hidden border-t border-black/10">
          <ErrorState error={actions.error} />
        </div>
      ) : (
        <>
          <label className="flex items-center gap-2 px-4 pb-3 text-sm text-slate-700 sm:px-6">
            Activity classifier
            <select value={classifier} className="rounded-md border border-slate-300 bg-white px-2 py-1"
              onChange={(event) => {
                const value: ClassifierMode =
                  event.currentTarget.value === "rules" ? "rules" : "embeddings";
                saveClassifierPreference(value);
                setSearchParams((previous) => {
                  const next = new URLSearchParams(previous);
                  if (value === "rules") next.set("classifier", "rules");
                  else next.delete("classifier");
                  return next;
                }, { replace: true });
              }}>
              <option value="embeddings">Embeddings</option>
              <option value="rules">Rule-based</option>
            </select>
          </label>
          {analytics.isPending ? (
              <div className="mb-6 overflow-hidden border-t border-black/10">
                <LoadingState label="Computing behavioral analytics…" />
              </div>
          ) : analytics.isError ? (
              <div className="mb-6 overflow-hidden border-t border-black/10">
                <ErrorState error={analytics.error} />
              </div>
          ) : (
              <>
                {(analytics.data.devices?.length ?? 0) >= 2 ? (
                  <div className="space-y-4 border-t border-black/10 p-4 sm:p-6">
                    <h2 className="text-sm font-semibold text-heading">Per-device activity timelines</h2>
                    {analytics.data.devices!.map((device) => {
                      const pct =
                        device.overall_human_confidence === null
                          ? null
                          : Math.round(Math.max(0, Math.min(1, device.overall_human_confidence)) * 100);
                      const confColor =
                        pct === null
                          ? "text-slate-500"
                          : pct >= 80
                            ? "text-emerald-700"
                            : pct >= 50
                              ? "text-amber-700"
                              : "text-[#b42318]";
                      return (
                        <div
                          key={device.device_id}
                          className="overflow-hidden"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-100 px-4 py-2.5 text-xs">
                            <span className="break-all font-mono font-semibold text-ink">
                              {device.device_id}
                            </span>
                            <div className="flex items-center gap-3">
                              <span className="text-slate-500">
                                {Math.round(device.active_work_ms / 60_000)}m active
                              </span>
                              <span className={`font-medium ${confColor}`}>
                                {pct === null ? "Insufficient data" : `${pct}% human confidence`}
                              </span>
                            </div>
                          </div>
                          <ActivityTimeline
                            key={`${userId}:${device.device_id}:${appliedRange.start}:${appliedRange.end}:${dayFocus?.revision ?? 0}`}
                            intervals={device.raw_intervals ?? []}
                            mergedTracks={device.intervals}
                            inputSamples={device.input_samples}
                            actions={sourceActions.filter((action) => action.device_id === device.device_id)}
                            onCorrectTab={async (observation, label) => {
                              await setTabCorrection(userId, observation, label);
                              await queryClient.invalidateQueries({ queryKey: ["analytics", userId] });
                            }}
                            onSetAppRule={async (appId, label) => {
                              await setAppRule(userId, appId, label);
                              await queryClient.invalidateQueries({ queryKey: ["analytics", userId] });
                            }}
                            rangeStart={appliedRange.start}
                            rangeEnd={appliedRange.end}
                            zoomToActivity={dayFocus !== null}
                          />
                        </div>
                      );
                    })}
                  </div>
                ) : (
                  <ActivityTimeline
                    key={`${userId}:${appliedRange.start}:${appliedRange.end}:${excludedDeviceIds.join(",")}:${dayFocus?.revision ?? 0}`}
                    intervals={analytics.data.devices?.[0]?.raw_intervals ?? analytics.data.raw_intervals ?? []}
                    mergedTracks={analytics.data.devices?.[0]?.intervals ?? analytics.data.intervals}
                    inputSamples={analytics.data.devices?.[0]?.input_samples ?? analytics.data.input_samples}
                    actions={
                      analytics.data.devices?.length === 1
                        ? sourceActions.filter(
                            (action) => action.device_id === analytics.data.devices![0].device_id,
                          )
                        : sourceActions
                    }
                    onCorrectTab={async (observation, label) => {
                      await setTabCorrection(userId, observation, label);
                      await queryClient.invalidateQueries({ queryKey: ["analytics", userId] });
                    }}
                    onSetAppRule={async (appId, label) => {
                      await setAppRule(userId, appId, label);
                      await queryClient.invalidateQueries({ queryKey: ["analytics", userId] });
                    }}
                    rangeStart={appliedRange.start}
                    rangeEnd={appliedRange.end}
                    zoomToActivity={dayFocus !== null}
                  />
                )}
              <Suspense
                fallback={
                  <div className="mb-6 overflow-hidden border-t border-black/10">
                    <LoadingState label="Preparing application chart…" />
                  </div>
                }
              >
                <AppActivityChart
                  activity={analytics.data.app_activity}
                  rangeStart={appliedRange.start}
                  rangeEnd={appliedRange.end}
                />
              </Suspense>
              </>
          )}
          {analytics.isSuccess && <AnalyticsOverview report={analytics.data} />}

        </>
      )}
    </section>
  );
}
