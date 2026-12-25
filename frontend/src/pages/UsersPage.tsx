import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  Brain,
  Clock,
  Layers,
  ShieldCheck,
  UsersRound,
} from "lucide-react";
import { useMemo, useState, type FormEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { activityCategories } from "../analytics";
import { getTeamOverview, getUsers, updateUserRole } from "../api";
import { readClassifierPreference, saveClassifierPreference } from "../classifierPreference";
import { ErrorState, LoadingState } from "../components/Feedback";
import { InfoTooltip } from "../components/InfoTooltip";
import { RoleBadge } from "../components/RoleBadge";
import { TeamDailyChart } from "../components/TeamDailyChart";
import { formatDetailedDuration, toDateTimeLocal } from "../lib";
import {
  readDayBoundaryPreference,
  readTeamRangePreference,
  saveDayBoundaryPreference,
  saveTeamRangePreference,
  type RangePreset,
  type StoredTeamRange,
} from "../rangePreference";
import { formatRelativeDelta, normalizeRoleKey, roleColor } from "../roles";
import type { ClassifierMode, RoleBenchmark, TeamMemberOverview, UserSummary } from "../types";
import { DEFAULT_DAY_BOUNDARY, recentWorkDays, workDayOnDate, type WorkDay } from "../workDays";

type SortKey = "active" | "work_share" | "confidence" | "role" | "name";

const FLAGGED_THRESHOLD = 0.8;

function presetRange(preset: RangePreset, workDays: WorkDay[]) {
  const endDay = workDays[workDays.length - 1];
  const count = preset === "today" ? 1 : preset === "7d" ? 7 : 28;
  const startDay = workDays[Math.max(0, workDays.length - count)];
  return {
    start: toDateTimeLocal(new Date(startDay.start)),
    end: toDateTimeLocal(new Date(endDay.end)),
  };
}

function dayRange(day: WorkDay) {
  return {
    start: toDateTimeLocal(new Date(day.start)),
    end: toDateTimeLocal(new Date(day.end)),
  };
}

function memberConfidence(confidence: number | null) {
  if (confidence === null) return { pct: null, label: "—", color: "text-slate-400" };
  const pct = Math.round(Math.max(0, Math.min(1, confidence)) * 100);
  if (pct >= 80) return { pct, label: `${pct}%`, color: "text-emerald-700" };
  if (pct >= 50) return { pct, label: `${pct}% · Review`, color: "text-amber-700" };
  return { pct, label: `${pct}% · Anomalous`, color: "text-[#b42318]" };
}

function FocusMixBar({
  deep,
  communication,
  distraction,
  uncategorized,
  active,
  heightClass = "h-1.5",
}: {
  deep: number;
  communication: number;
  distraction: number;
  uncategorized: number;
  active: number;
  heightClass?: string;
}) {
  const segments = [
    { key: "deep_work", ms: deep, color: activityCategories.deep_work[1], label: activityCategories.deep_work[0] },
    { key: "communication", ms: communication, color: activityCategories.communication[1], label: activityCategories.communication[0] },
    { key: "distraction", ms: distraction, color: activityCategories.distraction[1], label: activityCategories.distraction[0] },
    { key: "uncategorized", ms: uncategorized, color: activityCategories.uncategorized[1], label: activityCategories.uncategorized[0] },
  ] as const;

  return (
    <div className={`flex w-full overflow-hidden rounded-full bg-slate-100 ${heightClass}`}>
      {active > 0 &&
        segments.map((seg) => {
          const widthPct = (seg.ms / active) * 100;
          if (widthPct <= 0) return null;
          return (
            <span
              key={seg.key}
              style={{ width: `${widthPct}%`, backgroundColor: seg.color }}
              title={`${seg.label}: ${formatDetailedDuration(seg.ms)} (${Math.round(widthPct)}%)`}
            />
          );
        })}
    </div>
  );
}

export function UsersPage() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const classifier: ClassifierMode = readClassifierPreference(searchParams);
  const boundary = readDayBoundaryPreference(searchParams);
  const workDays = useMemo(() => recentWorkDays(new Date(), boundary), [boundary]);
  const dayBoundaries = useMemo(
    () => [...workDays.map((day) => day.start), workDays[workDays.length - 1].end],
    [workDays],
  );

  const initialTeamRange = useMemo(() => {
    const pref = readTeamRangePreference(searchParams);
    if (pref.kind === "preset") {
      return {
        preset: pref.preset,
        range: presetRange(pref.preset, workDays),
        selectedDay: null as number | null,
      };
    }
    const startMs = Date.parse(pref.start);
    const endMs = Date.parse(pref.end);
    const matchedDay = workDays.find(
      (day) =>
        Math.abs(day.start - startMs) < 60_000 && Math.abs(day.end - endMs) < 60_000,
    );
    return {
      preset: null as RangePreset | null,
      range: {
        start: toDateTimeLocal(new Date(startMs)),
        end: toDateTimeLocal(new Date(endMs)),
      },
      selectedDay: matchedDay?.start ?? null,
    };
    // Intentionally read once on mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const [activePreset, setActivePreset] = useState<RangePreset | null>(initialTeamRange.preset);
  const [draftRange, setDraftRange] = useState(initialTeamRange.range);
  const [range, setRange] = useState(initialTeamRange.range);
  const [selectedDay, setSelectedDay] = useState<number | null>(initialTeamRange.selectedDay);
  const [roleFilter, setRoleFilter] = useState<string>("__all__");
  const [flaggedOnly, setFlaggedOnly] = useState(false);
  const [sortKey, setSortKey] = useState<SortKey>("active");

  const appliedRange = useMemo(() => {
    const startMs = Date.parse(range.start);
    const endMs = Date.parse(range.end);
    if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) {
      const fallback = presetRange("7d", workDays);
      return {
        start: new Date(fallback.start).toISOString(),
        end: new Date(fallback.end).toISOString(),
      };
    }
    return {
      start: new Date(startMs).toISOString(),
      end: new Date(endMs).toISOString(),
    };
  }, [range, workDays]);

  const users = useQuery({
    queryKey: ["users"],
    queryFn: ({ signal }) => getUsers(signal),
  });

  const overview = useQuery({
    queryKey: ["team-overview", appliedRange.start, appliedRange.end, dayBoundaries, classifier],
    queryFn: ({ signal }) =>
      getTeamOverview(
        {
          start: appliedRange.start,
          end: appliedRange.end,
          boundaries: dayBoundaries,
          classifier,
        },
        signal,
      ),
  });

  const roleSuggestions = useMemo(() => {
    const map = new Map<string, string>();
    for (const user of users.data ?? []) {
      const trimmed = user.role?.trim();
      if (trimmed) {
        const key = normalizeRoleKey(trimmed);
        if (!map.has(key)) map.set(key, trimmed);
      }
    }
    return [...map.values()].sort((a, b) => a.localeCompare(b));
  }, [users.data]);

  const roleCounts = useMemo(() => {
    const counts = new Map<string, { key: string; label: string; count: number }>();
    let unassigned = 0;
    const source = overview.data?.members ?? users.data ?? [];
    for (const item of source) {
      const trimmed = item.role?.trim();
      if (!trimmed) {
        unassigned += 1;
        continue;
      }
      const key = normalizeRoleKey(trimmed);
      const existing = counts.get(key);
      if (existing) existing.count += 1;
      else counts.set(key, { key, label: trimmed, count: 1 });
    }
    return {
      roles: [...counts.values()].sort((a, b) => b.count - a.count || a.label.localeCompare(b.label)),
      unassigned,
    };
  }, [overview.data?.members, users.data]);

  const effectiveRoleFilter = useMemo(() => {
    if (roleFilter === "__all__") return "__all__";
    if (roleFilter === "__unassigned__") {
      return roleCounts.unassigned > 0 && roleCounts.roles.length > 0 ? "__unassigned__" : "__all__";
    }
    return roleCounts.roles.some((item) => item.key === roleFilter) ? roleFilter : "__all__";
  }, [roleFilter, roleCounts]);

  const summary = overview.data?.summary;
  const assessedCount =
    overview.data?.members.filter(
      (member) => member.overall_human_confidence !== null,
    ).length ?? 0;
  const effectiveFlaggedOnly = flaggedOnly && (summary ? summary.flagged_members > 0 : true);

  const roleBenchmarkMap = useMemo(() => {
    const map = new Map<string, RoleBenchmark>();
    for (const bench of overview.data?.roles ?? []) {
      map.set(normalizeRoleKey(bench.role), bench);
    }
    return map;
  }, [overview.data?.roles]);

  const maxActiveMs = useMemo(
    () => Math.max(0, ...(overview.data?.members ?? []).map((m) => m.active_work_ms)),
    [overview.data?.members],
  );

  const memberById = useMemo(() => {
    const map = new Map<string, TeamMemberOverview>();
    for (const member of overview.data?.members ?? []) map.set(member.id, member);
    return map;
  }, [overview.data?.members]);

  const displayedRows = useMemo(() => {
    const base: Array<{ user: UserSummary; metrics: TeamMemberOverview | null }> = (
      overview.data?.members
        ? overview.data.members.map((m) => ({
            user: { id: m.id, name: m.name, role: m.role },
            metrics: m,
          }))
        : (users.data ?? []).map((u) => ({ user: u, metrics: memberById.get(u.id) ?? null }))
    );

    const filtered = base.filter(({ user, metrics }) => {
      if (effectiveRoleFilter === "__unassigned__") {
        if (user.role?.trim()) return false;
      } else if (effectiveRoleFilter !== "__all__") {
        if (normalizeRoleKey(user.role) !== effectiveRoleFilter) return false;
      }
      if (effectiveFlaggedOnly) {
        const conf = metrics?.overall_human_confidence ?? null;
        if (conf === null || conf >= FLAGGED_THRESHOLD) return false;
      }
      return true;
    });

    filtered.sort((a, b) => {
      if (sortKey === "name") {
        return a.user.name.localeCompare(b.user.name);
      }
      if (sortKey === "role") {
        const ra = a.user.role?.trim() || "\uffff";
        const rb = b.user.role?.trim() || "\uffff";
        return ra.localeCompare(rb) || (b.metrics?.active_work_ms ?? 0) - (a.metrics?.active_work_ms ?? 0);
      }
      if (sortKey === "work_share") {
        const sa =
          a.metrics && a.metrics.active_work_ms > 0
            ? a.metrics.deep_work_ms / a.metrics.active_work_ms
            : -1;
        const sb =
          b.metrics && b.metrics.active_work_ms > 0
            ? b.metrics.deep_work_ms / b.metrics.active_work_ms
            : -1;
        return sb - sa || a.user.name.localeCompare(b.user.name);
      }
      if (sortKey === "confidence") {
        const ca = a.metrics?.overall_human_confidence ?? 2;
        const cb = b.metrics?.overall_human_confidence ?? 2;
        return ca - cb || a.user.name.localeCompare(b.user.name);
      }
      return (
        (b.metrics?.active_work_ms ?? 0) - (a.metrics?.active_work_ms ?? 0) ||
        a.user.name.localeCompare(b.user.name)
      );
    });

    return filtered;
  }, [overview.data?.members, users.data, memberById, effectiveRoleFilter, effectiveFlaggedOnly, sortKey]);

  const totalDeepShare =
    summary && summary.total_active_work_ms > 0
      ? Math.round((summary.total_deep_work_ms / summary.total_active_work_ms) * 100)
      : 0;

  function syncTeamRangeUrl(value: StoredTeamRange) {
    saveTeamRangePreference(value);
    setSearchParams(
      (previous) => {
        const next = new URLSearchParams(previous);
        if (value.kind === "preset") {
          next.delete("start");
          next.delete("end");
          if (value.preset === "7d") next.delete("preset");
          else next.set("preset", value.preset);
        } else {
          next.delete("preset");
          next.set("start", value.start);
          next.set("end", value.end);
        }
        return next;
      },
      { replace: true },
    );
  }

  function handlePreset(preset: RangePreset) {
    const next = presetRange(preset, workDays);
    setActivePreset(preset);
    setSelectedDay(null);
    setDraftRange(next);
    setRange(next);
    syncTeamRangeUrl({ kind: "preset", preset });
  }

  function applyRange(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const startMs = Date.parse(draftRange.start);
    const endMs = Date.parse(draftRange.end);
    if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || startMs > endMs) return;
    setActivePreset(null);
    setSelectedDay(null);
    setRange(draftRange);
    syncTeamRangeUrl({
      kind: "custom",
      start: new Date(startMs).toISOString(),
      end: new Date(endMs).toISOString(),
    });
  }

  function jumpToNow() {
    setActivePreset(null);
    setSelectedDay(null);
    const now = toDateTimeLocal(new Date());
    const next = {
      start: draftRange.start <= now ? draftRange.start : now,
      end: now,
    };
    setDraftRange(next);
    setRange(next);
    const startMs = Date.parse(next.start);
    const endMs = Date.parse(next.end);
    if (Number.isFinite(startMs) && Number.isFinite(endMs) && startMs <= endMs) {
      syncTeamRangeUrl({
        kind: "custom",
        start: new Date(startMs).toISOString(),
        end: new Date(endMs).toISOString(),
      });
    }
  }

  function handleSelectDay(day: WorkDay) {
    const next = dayRange(day);
    setActivePreset(null);
    setSelectedDay(day.start);
    setDraftRange(next);
    setRange(next);
    syncTeamRangeUrl({
      kind: "custom",
      start: new Date(day.start).toISOString(),
      end: new Date(day.end).toISOString(),
    });
  }

  function handleClassifierChange(nextMode: ClassifierMode) {
    saveClassifierPreference(nextMode);
    setSearchParams(
      (previous) => {
        const next = new URLSearchParams(previous);
        if (nextMode === "rules") next.set("classifier", "rules");
        else next.delete("classifier");
        return next;
      },
      { replace: true },
    );
  }

  async function handleRoleSave(userId: string, role: string | null) {
    await updateUserRole(userId, role);
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["users"] }),
      queryClient.invalidateQueries({ queryKey: ["team-overview"] }),
      queryClient.invalidateQueries({ queryKey: ["role-benchmark"] }),
    ]);
  }

  function userLink(userId: string) {
    const params = new URLSearchParams({
      start: appliedRange.start,
      end: appliedRange.end,
    });
    if (classifier === "rules") params.set("classifier", "rules");
    if (boundary !== DEFAULT_DAY_BOUNDARY) params.set("dayStart", boundary);
    return `/users/${userId}?${params.toString()}`;
  }

  const totalMembers = overview.data?.members.length ?? users.data?.length ?? 0;

  return (
    <section>
      {/* Header */}
      <div className="mb-6 flex flex-col justify-between gap-5 lg:flex-row lg:items-end">
        <div>
          <p className="mb-2 text-xs font-semibold uppercase tracking-[0.18em] text-accent">
            Overview
          </p>
          <h1 className="text-3xl font-semibold tracking-[-0.04em] sm:text-4xl">Team activity</h1>
        </div>

        <div className="flex flex-wrap items-center gap-5">
          <label className="flex items-center gap-2 text-xs font-medium text-slate-600">
            Activity classifier
            <select
              value={classifier}
              onChange={(event) =>
                handleClassifierChange(event.currentTarget.value === "rules" ? "rules" : "embeddings")
              }
              className="rounded-lg border border-slate-300 bg-white px-2.5 py-1.5 text-sm font-normal text-ink outline-none focus:border-accent"
            >
              <option value="embeddings">Embeddings</option>
              <option value="rules">Rule-based</option>
            </select>
          </label>

          <div className="flex items-center gap-3">
            <span className="grid size-9 place-items-center rounded-xl bg-accent/10 text-accent">
              <UsersRound className="size-4" aria-hidden="true" />
            </span>
            <div>
              <p className="text-xs text-slate-500">Tracked users</p>
              <p className="text-lg font-semibold leading-5 tabular-nums">
                {users.data?.length ?? "—"}
                {summary && summary.online_members > 0 && (
                  <span className="ml-2 inline-flex items-center gap-1 text-xs font-medium text-emerald-700">
                    <span className="size-1.5 rounded-full bg-emerald-500" aria-hidden="true" />
                    {summary.online_members} online
                  </span>
                )}
              </p>
            </div>
          </div>
        </div>
      </div>

      {/* Period & range toolbar */}
      <form
        onSubmit={applyRange}
        className="mb-6 flex flex-col gap-3 border-t border-black/10 px-4 py-3 sm:px-6 xl:flex-row xl:items-end xl:justify-between"
      >
        <div className="flex items-center gap-1.5">
          {(
            [
              ["today", "Today"],
              ["7d", "7 days"],
              ["28d", "4 weeks"],
            ] as const
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              onClick={() => handlePreset(key)}
              className={`rounded-lg px-3 py-1.5 text-xs font-medium transition focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent ${
                activePreset === key
                  ? "bg-heading text-white"
                  : "border border-slate-200 bg-white text-slate-700 hover:border-slate-300 hover:bg-slate-50"
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="flex flex-col gap-3 sm:flex-row sm:items-end">
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-slate-500">From</span>
            <input
              type="datetime-local"
              value={draftRange.start}
              max={draftRange.end}
              onChange={(event) =>
                setDraftRange((current) => ({ ...current, start: event.target.value }))
              }
              required
              className="w-full rounded-xl border border-slate-200 bg-white px-3 py-1.5 text-sm outline-none transition focus:border-accent focus:ring-2 focus:ring-accent/10"
            />
          </label>
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-slate-500">To</span>
            <input
              type="datetime-local"
              value={draftRange.end}
              min={draftRange.start}
              onChange={(event) =>
                setDraftRange((current) => ({ ...current, end: event.target.value }))
              }
              required
              className="w-full rounded-xl border border-slate-200 bg-white px-3 py-1.5 text-sm outline-none transition focus:border-accent focus:ring-2 focus:ring-accent/10"
            />
          </label>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={jumpToNow}
              className="inline-flex items-center justify-center rounded-xl border border-slate-200 bg-white px-3.5 py-2 text-xs font-medium text-slate-700 transition hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              Now
            </button>
            <button
              type="submit"
              className="inline-flex items-center justify-center rounded-xl bg-heading px-4 py-2 text-xs font-medium text-white transition hover:bg-[#103653] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            >
              Apply
            </button>
          </div>
        </div>
      </form>

      {/* Team summary (mirrors AnalyticsSummary) */}
      <section aria-label="Team summary" className="mb-6 overflow-hidden border-t border-black/10">
        {overview.isError ? (
          <ErrorState error={overview.error} />
        ) : (
          <>
            <div className="grid grid-cols-1 gap-x-6 px-4 pt-2 sm:grid-cols-2 sm:px-6 lg:grid-cols-4">
              <div className="min-w-0 border-b border-slate-200 py-3 lg:border-b-0">
                <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                  <span>Work</span>
                  <Layers className="size-4 text-accent" aria-hidden="true" />
                </div>
                <p className="mt-2 text-2xl font-semibold tracking-tight text-ink tabular-nums">
                  {summary ? formatDetailedDuration(summary.total_deep_work_ms) : "—"}
                </p>
                <p className="mt-1 text-xs text-slate-400">
                  {summary ? `${totalDeepShare}% of active time` : "Loading…"}
                </p>
              </div>

              <div className="min-w-0 border-b border-slate-200 py-3 lg:border-b-0">
                <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                  <span>Active time</span>
                  <Clock className="size-4 text-slate-400" aria-hidden="true" />
                </div>
                <p className="mt-2 text-2xl font-semibold tracking-tight text-ink tabular-nums">
                  {summary ? formatDetailedDuration(summary.total_active_work_ms) : "—"}
                </p>
                <p className="mt-1 text-xs text-slate-400">
                  {summary
                    ? `Median ${formatDetailedDuration(summary.median_active_work_ms)} / active member`
                    : "Loading…"}
                </p>
              </div>

              <div className="min-w-0 border-b border-slate-200 py-3 sm:border-b-0">
                <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                  <span className="inline-flex items-center gap-1">
                    Avg. focus streak
                    <InfoTooltip
                      title="Avg. focus streak"
                      text="Median focus streak across active team members in the selected range."
                    />
                  </span>
                  <Brain className="size-4 text-accent" aria-hidden="true" />
                </div>
                <p className="mt-2 text-2xl font-semibold tracking-tight text-ink tabular-nums">
                  {summary ? formatDetailedDuration(summary.median_focus_streak_ms) : "—"}
                </p>
                <p className="mt-1 text-xs text-slate-400">
                  {summary
                    ? `${summary.active_members} of ${summary.total_members} active`
                    : "Loading…"}
                </p>
              </div>

              <div className="min-w-0 py-3">
                <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                  <span className="inline-flex items-center gap-1">
                    Authenticity
                    <InfoTooltip
                      title="Authenticity"
                      text="Team members whose human confidence score is below 80% in the selected range."
                    />
                  </span>
                  <ShieldCheck className="size-4 text-slate-400" aria-hidden="true" />
                </div>
                <p className="mt-2 text-2xl font-semibold tracking-tight tabular-nums">
                  {!summary ? (
                    <span className="text-ink">—</span>
                  ) : assessedCount === 0 ? (
                    <span className="text-slate-600">Insufficient data</span>
                  ) : summary.flagged_members === 0 ? (
                    <span className="text-emerald-700">No flags</span>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setFlaggedOnly((current) => !current)}
                      className="text-[#b42318] underline-offset-4 hover:underline"
                    >
                      {summary.flagged_members} flagged
                    </button>
                  )}
                </p>
                <p className="mt-1 text-xs text-slate-400">
                  {!summary
                    ? "Loading…"
                    : summary.flagged_members > 0
                      ? effectiveFlaggedOnly
                        ? "Showing flagged only"
                        : "Click count to filter"
                      : `${assessedCount} of ${summary.total_members} assessed`}
                </p>
              </div>
            </div>

            <div className="px-4 pt-5 pb-4 sm:px-6">
              <div className="border-t border-slate-200 pt-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-xs font-semibold text-slate-500">Time distribution</span>
                  {summary && (
                    <div className="flex flex-wrap gap-x-4 gap-y-1.5 text-xs text-slate-600">
                      {(
                        [
                          ["deep_work", summary.total_deep_work_ms],
                          ["communication", summary.total_communication_ms],
                          ["distraction", summary.total_distraction_ms],
                          ["uncategorized", summary.total_uncategorized_ms],
                        ] as const
                      ).map(([key, ms]) => (
                        <div key={key} className="flex items-center gap-1.5">
                          <span
                            className="size-2.5 rounded-sm"
                            style={{ backgroundColor: activityCategories[key][1] }}
                            aria-hidden="true"
                          />
                          <span className="font-medium text-slate-700">
                            {activityCategories[key][0]}
                          </span>
                          <span className="text-slate-400">{formatDetailedDuration(ms)}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
                <div className="mt-3">
                  <FocusMixBar
                    deep={summary?.total_deep_work_ms ?? 0}
                    communication={summary?.total_communication_ms ?? 0}
                    distraction={summary?.total_distraction_ms ?? 0}
                    uncategorized={summary?.total_uncategorized_ms ?? 0}
                    active={summary?.total_active_work_ms ?? 0}
                    heightClass="h-3"
                  />
                </div>
              </div>
            </div>
          </>
        )}
      </section>

      {/* Team daily hours */}
      <TeamDailyChart
        days={workDays}
        members={overview.data?.members ?? []}
        boundary={boundary}
        onBoundaryChange={(value) => {
          saveDayBoundaryPreference(value);
          const nextDays = recentWorkDays(new Date(), value);
          let nextRange: StoredTeamRange | null = null;
          if (activePreset) {
            const next = presetRange(activePreset, nextDays);
            setDraftRange(next);
            setRange(next);
            nextRange = { kind: "preset", preset: activePreset };
          } else if (selectedDay !== null) {
            const shifted = workDayOnDate(new Date(selectedDay), value);
            const next = dayRange(shifted);
            setSelectedDay(shifted.start);
            setDraftRange(next);
            setRange(next);
            nextRange = {
              kind: "custom",
              start: new Date(shifted.start).toISOString(),
              end: new Date(shifted.end).toISOString(),
            };
          } else {
            setSelectedDay(null);
          }
          if (nextRange) saveTeamRangePreference(nextRange);
          setSearchParams(
            (previous) => {
              const next = new URLSearchParams(previous);
              if (value === DEFAULT_DAY_BOUNDARY) next.delete("dayStart");
              else next.set("dayStart", value);
              if (nextRange?.kind === "custom") {
                next.delete("preset");
                next.set("start", nextRange.start);
                next.set("end", nextRange.end);
              }
              return next;
            },
            { replace: true },
          );
        }}
        selectedDay={selectedDay}
        onSelectDay={handleSelectDay}
        pending={overview.isPending && !overview.data}
        error={overview.error}
      />

      {/* Team members (all visible by default) */}
      <section aria-label="Team members" className="mb-8 border-t border-black/10">
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-6">
          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              onClick={() => setRoleFilter("__all__")}
              className={`rounded-full px-3 py-1 text-xs font-medium transition ${
                effectiveRoleFilter === "__all__"
                  ? "bg-heading text-white"
                  : "border border-slate-200 bg-white text-slate-700 hover:border-slate-300"
              }`}
            >
              All ({totalMembers})
            </button>
            {roleCounts.roles.map((item) => {
              const selected = effectiveRoleFilter === item.key;
              return (
                <button
                  key={item.key}
                  type="button"
                  onClick={() => setRoleFilter(selected ? "__all__" : item.key)}
                  className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs font-medium transition ${
                    selected
                      ? "bg-heading text-white"
                      : "border border-slate-200 bg-white text-slate-700 hover:border-slate-300"
                  }`}
                >
                  <span
                    className="size-1.5 rounded-full"
                    style={{ backgroundColor: selected ? "#ffffff" : roleColor(item.label) }}
                    aria-hidden="true"
                  />
                  <span>
                    {item.label} ({item.count})
                  </span>
                </button>
              );
            })}
            {roleCounts.unassigned > 0 && roleCounts.roles.length > 0 && (
              <button
                type="button"
                onClick={() =>
                  setRoleFilter(effectiveRoleFilter === "__unassigned__" ? "__all__" : "__unassigned__")
                }
                className={`rounded-full px-3 py-1 text-xs font-medium transition ${
                  effectiveRoleFilter === "__unassigned__"
                    ? "bg-heading text-white"
                    : "border border-slate-200 bg-white text-slate-600 hover:border-slate-300"
                }`}
              >
                Unassigned ({roleCounts.unassigned})
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-3">
            {(summary?.flagged_members ?? 0) > 0 && (
              <button
                type="button"
                onClick={() => setFlaggedOnly((current) => !current)}
                className={`rounded-full px-3 py-1 text-xs font-medium transition ${
                  effectiveFlaggedOnly
                    ? "bg-[#b42318] text-white"
                    : "border border-amber-200 bg-amber-50/70 text-amber-800 hover:bg-amber-100/70"
                }`}
              >
                Flagged only ({summary!.flagged_members})
              </button>
            )}
            <label className="flex items-center gap-2 text-xs text-slate-500">
              Sort
              <select
                value={sortKey}
                onChange={(event) => setSortKey(event.currentTarget.value as SortKey)}
                className="rounded-lg border border-slate-300 bg-white px-2 py-1 text-xs text-ink outline-none focus:border-accent"
              >
                <option value="active">Active time</option>
                <option value="work_share">Work %</option>
                <option value="confidence">Authenticity (lowest)</option>
                <option value="role">Role</option>
                <option value="name">Name</option>
              </select>
            </label>
          </div>
        </div>

        <div className="overflow-x-auto">
          {users.isPending && !overview.data ? (
            <LoadingState label="Loading users…" />
          ) : users.isError ? (
            <ErrorState error={users.error} />
          ) : displayedRows.length === 0 ? (
            <div className="grid min-h-40 place-items-center border-t border-slate-100 px-5 text-sm text-slate-500">
              {totalMembers === 0
                ? "No users are available yet."
                : "No team members match the current filter."}
            </div>
          ) : (
            <table className="w-full border-collapse text-left">
              <thead>
                <tr className="border-y border-slate-100 text-xs uppercase tracking-wider text-slate-500">
                  <th className="px-4 py-3 font-medium sm:px-6">Member</th>
                  <th className="px-4 py-3 font-medium">
                    <span className="inline-flex items-center gap-1">
                      Work &amp; active
                      <InfoTooltip
                        title="Work & active"
                        text="Bar length shows active time relative to the highest member; the dark inner fill is work time. The thin vertical marker shows the median active time for that member's role."
                      />
                    </span>
                  </th>
                  <th className="hidden px-4 py-3 font-medium md:table-cell">Focus mix</th>
                  <th className="px-4 py-3 font-medium">Authenticity</th>
                  <th className="w-12 px-4 py-3 sm:px-6">
                    <span className="sr-only">Open</span>
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-100">
                {displayedRows.map(({ user, metrics }) => {
                  const bench = user.role ? roleBenchmarkMap.get(normalizeRoleKey(user.role)) : undefined;
                  const showRoleTick = Boolean(bench && bench.active_member_count >= 2 && maxActiveMs > 0);
                  const activeWidthPct =
                    metrics && maxActiveMs > 0 ? (metrics.active_work_ms / maxActiveMs) * 100 : 0;
                  const workInsidePct =
                    metrics && metrics.active_work_ms > 0
                      ? (metrics.deep_work_ms / metrics.active_work_ms) * 100
                      : 0;
                  const tickPct =
                    showRoleTick && bench ? Math.min(100, (bench.median_active_work_ms / maxActiveMs) * 100) : 0;
                  const deltaText =
                    showRoleTick && bench && metrics && metrics.active_work_ms > 0
                      ? formatRelativeDelta(metrics.active_work_ms, bench.median_active_work_ms)
                      : null;
                  const workPct =
                    metrics && metrics.active_work_ms > 0
                      ? Math.round((metrics.deep_work_ms / metrics.active_work_ms) * 100)
                      : 0;
                  const conf = memberConfidence(metrics?.overall_human_confidence ?? null);
                  const href = userLink(user.id);

                  return (
                    <tr
                      key={user.id}
                      onClick={(event) => {
                        if (event.defaultPrevented) return;
                        if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
                        if (typeof window !== "undefined" && window.getSelection()?.toString()) return;
                        const target = event.target as HTMLElement | null;
                        if (target?.closest("a, button, input, select, form")) return;
                        void navigate(href);
                      }}
                      className="group cursor-pointer transition-colors hover:bg-accent/5"
                    >
                      <td className="px-4 py-4 sm:px-6">
                        <div className="flex flex-wrap items-center gap-3">
                          <Link
                            to={href}
                            className="flex items-center gap-3 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
                          >
                            <span className="relative grid size-9 shrink-0 place-items-center rounded-full bg-heading text-sm font-semibold text-white">
                              {user.name.trim().charAt(0).toUpperCase() || "?"}
                              {metrics?.is_online && (
                                <span
                                  className="absolute -bottom-0.5 -right-0.5 size-2.5 rounded-full border-2 border-canvas bg-emerald-500"
                                  title="Online"
                                  aria-label="Online"
                                />
                              )}
                            </span>
                            <span className="font-medium text-ink transition-colors group-hover:text-accent">
                              {user.name}
                            </span>
                          </Link>
                          <RoleBadge
                            role={user.role}
                            suggestions={roleSuggestions}
                            editable
                            onSave={(nextRole) => handleRoleSave(user.id, nextRole)}
                          />
                        </div>
                      </td>

                      <td className="min-w-[180px] px-4 py-4">
                        {!metrics ? (
                          <div className="space-y-2">
                            <div className="h-3.5 w-20 animate-pulse rounded bg-slate-200/70" />
                            <div className="h-2 w-full animate-pulse rounded-full bg-slate-100" />
                          </div>
                        ) : (
                          <div className="space-y-1.5">
                            <div className="flex items-baseline justify-between gap-2 text-xs tabular-nums">
                              <span className="font-semibold text-ink">
                                {formatDetailedDuration(metrics.active_work_ms)}
                              </span>
                              {deltaText && bench && (
                                <span
                                  className="text-[11px] text-slate-400"
                                  title={`${bench.role} median: ${formatDetailedDuration(bench.median_active_work_ms)}`}
                                >
                                  {deltaText}
                                </span>
                              )}
                            </div>
                            <div
                              className="relative h-2 w-full overflow-visible rounded-full bg-slate-100"
                              title={
                                bench && showRoleTick
                                  ? `Active ${formatDetailedDuration(metrics.active_work_ms)} · Work ${formatDetailedDuration(metrics.deep_work_ms)} · ${bench.role} median ${formatDetailedDuration(bench.median_active_work_ms)}`
                                  : `Active ${formatDetailedDuration(metrics.active_work_ms)} · Work ${formatDetailedDuration(metrics.deep_work_ms)}`
                              }
                            >
                              <div
                                className="h-full overflow-hidden rounded-full bg-[#b9d9ea]"
                                style={{ width: `${activeWidthPct}%` }}
                              >
                                <div
                                  className="h-full rounded-full bg-accent"
                                  style={{ width: `${workInsidePct}%` }}
                                />
                              </div>
                              {showRoleTick && (
                                <span
                                  aria-hidden="true"
                                  className="absolute -top-0.5 -bottom-0.5 w-0.5 -translate-x-1/2 rounded-full bg-heading/80"
                                  style={{ left: `${tickPct}%` }}
                                />
                              )}
                            </div>
                          </div>
                        )}
                      </td>

                      <td className="hidden min-w-[160px] px-4 py-4 md:table-cell">
                        {!metrics ? (
                          <div className="space-y-2">
                            <div className="h-3.5 w-14 animate-pulse rounded bg-slate-200/70" />
                            <div className="h-1.5 w-full animate-pulse rounded-full bg-slate-100" />
                          </div>
                        ) : (
                          <div className="space-y-1.5">
                            <span className="text-xs text-slate-500 tabular-nums">
                              {metrics.active_work_ms > 0 ? `${workPct}% work` : "No activity"}
                            </span>
                            <FocusMixBar
                              deep={metrics.deep_work_ms}
                              communication={metrics.communication_ms}
                              distraction={metrics.distraction_ms}
                              uncategorized={metrics.uncategorized_ms}
                              active={metrics.active_work_ms}
                            />
                          </div>
                        )}
                      </td>

                      <td className="whitespace-nowrap px-4 py-4 text-xs font-medium tabular-nums">
                        {!metrics ? (
                          <div className="h-3.5 w-16 animate-pulse rounded bg-slate-200/70" />
                        ) : (
                          <span className={conf.color}>{conf.label}</span>
                        )}
                      </td>

                      <td className="p-0">
                        <Link
                          to={href}
                          className="grid place-items-center px-4 py-4 text-slate-400 transition-colors group-hover:text-accent focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-accent sm:px-6"
                          aria-label={`View ${user.name}`}
                        >
                          <ArrowRight
                            className="size-4 transition-transform group-hover:translate-x-0.5"
                            aria-hidden="true"
                          />
                        </Link>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </section>

      {/* Comparison by role */}
      <section aria-label="Comparison by role" className="border-t border-black/10 px-4 py-5 sm:px-6">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-3">
            <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent">
              <Layers className="size-5" aria-hidden="true" />
            </span>
            <h2 className="font-semibold tracking-tight">Comparison by role</h2>
          </div>
          {overview.data && overview.data.roles.length > 0 && (
            <span className="text-xs text-slate-400">
              Medians across active members in the selected range
            </span>
          )}
        </div>

        {overview.isPending && !overview.data ? (
          <LoadingState label="Computing role comparison…" />
        ) : !overview.data || overview.data.roles.length === 0 ? (
          <p className="mt-4 text-sm text-slate-500">
            Assign roles to team members above to compare metrics across roles.
          </p>
        ) : (
          <div className="mt-4 overflow-x-auto">
            {(() => {
              const rows: Array<{ bench: RoleBenchmark; isBaseline: boolean }> = [
                ...overview.data.roles.map((bench) => ({ bench, isBaseline: false })),
                ...(overview.data.team_median
                  ? [{ bench: overview.data.team_median, isBaseline: true }]
                  : []),
              ];
              const maxMedianActive = Math.max(
                0,
                ...rows.map((r) => r.bench.median_active_work_ms),
              );
              return (
                <table className="w-full border-collapse text-left">
                  <thead>
                    <tr className="border-y border-slate-100 text-xs uppercase tracking-wider text-slate-500">
                      <th className="py-3 pr-4 font-medium">Role</th>
                      <th className="px-4 py-3 font-medium">Median active &amp; work</th>
                      <th className="hidden px-4 py-3 font-medium md:table-cell">Focus mix</th>
                      <th className="px-4 py-3 font-medium">Focus / Distractions</th>
                      <th className="py-3 pl-4 font-medium">Flagged</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-slate-100">
                    {rows.map(({ bench, isBaseline }) => {
                      const key = normalizeRoleKey(bench.role);
                      const selected = !isBaseline && effectiveRoleFilter === key;
                      const widthPct =
                        maxMedianActive > 0
                          ? (bench.median_active_work_ms / maxMedianActive) * 100
                          : 0;
                      const workSharePct = Math.round(bench.median_deep_work_share * 100);
                      return (
                        <tr
                          key={isBaseline ? "__team_median__" : key}
                          onClick={
                            isBaseline
                              ? undefined
                              : () => setRoleFilter(selected ? "__all__" : key)
                          }
                          className={`${
                            isBaseline
                              ? "bg-slate-50/70 text-slate-700"
                              : selected
                                ? "cursor-pointer bg-accent/10"
                                : "cursor-pointer transition-colors hover:bg-accent/5"
                          }`}
                        >
                          <td className="py-3.5 pr-4 text-sm">
                            <div className="flex items-center gap-2">
                              {!isBaseline && (
                                <span
                                  className="size-2 shrink-0 rounded-full"
                                  style={{ backgroundColor: roleColor(bench.role) }}
                                  aria-hidden="true"
                                />
                              )}
                              <span className={isBaseline ? "font-medium" : "font-semibold text-ink"}>
                                {bench.role}
                              </span>
                              <span className="text-xs text-slate-400 tabular-nums">
                                {bench.active_member_count}/{bench.member_count} active
                              </span>
                            </div>
                          </td>
                          <td className="min-w-[180px] px-4 py-3.5">
                            <div className="space-y-1.5">
                              <div className="flex items-baseline justify-between gap-2 text-xs tabular-nums">
                                <span className="font-semibold text-ink">
                                  {formatDetailedDuration(bench.median_active_work_ms)}
                                </span>
                                <span className="text-slate-400">{workSharePct}% work</span>
                              </div>
                              <div className="h-2 w-full overflow-hidden rounded-full bg-slate-100">
                                <div
                                  className="h-full overflow-hidden rounded-full bg-[#b9d9ea]"
                                  style={{ width: `${widthPct}%` }}
                                >
                                  <div
                                    className="h-full rounded-full bg-accent"
                                    style={{ width: `${workSharePct}%` }}
                                  />
                                </div>
                              </div>
                            </div>
                          </td>
                          <td className="hidden min-w-[150px] px-4 py-3.5 md:table-cell">
                            <FocusMixBar
                              deep={bench.total_deep_work_ms}
                              communication={bench.total_communication_ms}
                              distraction={bench.total_distraction_ms}
                              uncategorized={bench.total_uncategorized_ms}
                              active={bench.total_active_work_ms}
                            />
                          </td>
                          <td className="whitespace-nowrap px-4 py-3.5 text-xs text-slate-600 tabular-nums">
                            {formatDetailedDuration(bench.median_focus_streak_ms)}
                            {" · "}
                            {bench.median_switches_per_hour !== null
                              ? `~${Math.round(bench.median_switches_per_hour)}/h`
                              : "—"}
                          </td>
                          <td className="whitespace-nowrap py-3.5 pl-4 text-xs font-medium tabular-nums">
                            {bench.flagged_count > 0 ? (
                              <span className="text-[#b42318]">{bench.flagged_count} flagged</span>
                            ) : (
                              <span className="text-emerald-700">0</span>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              );
            })()}
          </div>
        )}
      </section>
    </section>
  );
}
