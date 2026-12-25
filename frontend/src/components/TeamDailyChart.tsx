import { CalendarRange } from "lucide-react";
import { useMemo, useState } from "react";
import { formatDetailedDuration } from "../lib";
import { normalizeRoleKey, roleColor } from "../roles";
import type { TeamMemberOverview } from "../types";
import type { WorkDay } from "../workDays";
import { ErrorState, LoadingState } from "./Feedback";
import { InfoTooltip } from "./InfoTooltip";

const dayLabel = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const fullDayLabel = new Intl.DateTimeFormat(undefined, { dateStyle: "full" });

type ChartMode = "total" | "by_role";

interface TeamDailyChartProps {
  days: WorkDay[];
  members: TeamMemberOverview[];
  boundary: string;
  onBoundaryChange: (value: string) => void;
  selectedDay: number | null;
  onSelectDay: (day: WorkDay) => void;
  pending: boolean;
  error: Error | null;
}

interface RoleSeries {
  key: string;
  label: string;
  color: string;
  totals: number[];
}

export function TeamDailyChart({
  days,
  members,
  boundary,
  onBoundaryChange,
  selectedDay,
  onSelectDay,
  pending,
  error,
}: TeamDailyChartProps) {
  const [mode, setMode] = useState<ChartMode>("total");

  const { dayTotals, roleSeries, maxHours, hasRoles } = useMemo(() => {
    const totals = days.map((_, index) =>
      members.reduce((sum, member) => sum + (member.daily_work_ms[index] ?? 0), 0),
    );
    const byKey = new Map<string, RoleSeries>();
    let anyAssignedRole = false;
    for (const member of members) {
      const displayRole = member.role?.trim() || "Unassigned";
      const key = normalizeRoleKey(member.role) || "__unassigned__";
      if (member.role?.trim()) anyAssignedRole = true;
      let series = byKey.get(key);
      if (!series) {
        series = {
          key,
          label: displayRole,
          color: member.role?.trim() ? roleColor(displayRole) : roleColor(null),
          totals: new Array<number>(days.length).fill(0),
        };
        byKey.set(key, series);
      }
      for (let i = 0; i < days.length; i += 1) {
        series.totals[i] += member.daily_work_ms[i] ?? 0;
      }
    }
    const ordered = [...byKey.values()].sort((a, b) => {
      if (a.key === "__unassigned__") return 1;
      if (b.key === "__unassigned__") return -1;
      const sumA = a.totals.reduce((s, v) => s + v, 0);
      const sumB = b.totals.reduce((s, v) => s + v, 0);
      return sumB - sumA || a.label.localeCompare(b.label);
    });
    const peakHours = Math.max(...totals.map((ms) => ms / 3_600_000), 0);
    const step = peakHours > 40 ? 16 : peakHours > 16 ? 8 : 4;
    const roundedMax = Math.max(step, Math.ceil(peakHours / step) * step);
    return { dayTotals: totals, roleSeries: ordered, maxHours: roundedMax, hasRoles: anyAssignedRole };
  }, [days, members]);

  const effectiveMode: ChartMode = hasRoles ? mode : "total";

  return (
    <section aria-label="Team daily hours" className="mb-6 border-t border-black/10 px-4 py-5 sm:px-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <CalendarRange className="size-5 text-accent" aria-hidden="true" />
          <h2 className="font-semibold">Team daily hours</h2>
        </div>

        <div className="flex flex-wrap items-center gap-3">
          {hasRoles && (
            <div className="inline-flex rounded-lg border border-slate-200 bg-white p-0.5 text-xs">
              <button
                type="button"
                onClick={() => setMode("total")}
                className={`rounded-md px-2.5 py-1 font-medium transition ${
                  effectiveMode === "total"
                    ? "bg-heading text-white"
                    : "text-slate-600 hover:text-ink"
                }`}
              >
                Total
              </button>
              <button
                type="button"
                onClick={() => setMode("by_role")}
                className={`rounded-md px-2.5 py-1 font-medium transition ${
                  effectiveMode === "by_role"
                    ? "bg-heading text-white"
                    : "text-slate-600 hover:text-ink"
                }`}
              >
                By role
              </button>
            </div>
          )}

          <label className="flex items-center gap-2 text-sm text-slate-600">
            <span className="inline-flex items-center gap-1">
              Day starts at
              <InfoTooltip
                title="Day starts at"
                text="Sets when a work day rolls over (default 04:00 so late-night work before 4 AM stays on the previous day)."
              />
            </span>
            <input
              type="time"
              value={boundary}
              required
              onChange={(event) => {
                if (event.currentTarget.value) onBoundaryChange(event.currentTarget.value);
              }}
              className="rounded-md border border-slate-300 bg-white px-2 py-1 text-sm text-ink"
            />
          </label>
        </div>
      </div>

      {effectiveMode === "by_role" && !pending && !error && (
        <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-slate-600">
          {roleSeries.map((series) => (
            <span key={series.key} className="inline-flex items-center gap-1.5">
              <span
                className="size-2 rounded-full"
                style={{ backgroundColor: series.color }}
                aria-hidden="true"
              />
              <span>{series.label}</span>
            </span>
          ))}
        </div>
      )}

      {pending ? (
        <LoadingState label="Loading team daily hours…" />
      ) : error ? (
        <ErrorState error={error} />
      ) : (
        <div className="mt-4 overflow-x-auto pb-1 pt-2">
          <div className="grid min-w-[610px] grid-cols-[2.75rem_minmax(0,1fr)] gap-x-2">
            <div className="relative h-40 text-xs tabular-nums text-slate-500" aria-hidden="true">
              {[0, 1, 2, 3, 4].map((tick) => (
                <span
                  key={tick}
                  className="absolute right-0 -translate-y-1/2"
                  style={{ top: `${tick * 25}%` }}
                >
                  {Math.round((maxHours * (4 - tick)) / 4)}h
                </span>
              ))}
            </div>
            <div>
              <div className="relative h-40">
                {[0, 1, 2, 3, 4].map((tick) => (
                  <div
                    key={tick}
                    aria-hidden="true"
                    className="pointer-events-none absolute inset-x-0 border-t border-slate-200"
                    style={{ top: `${tick * 25}%` }}
                  />
                ))}
                <div className="relative grid h-full grid-cols-[repeat(28,minmax(0,1fr))] gap-1">
                  {days.map((day, index) => {
                    const totalMs = dayTotals[index] ?? 0;
                    const breakdown = roleSeries
                      .filter((s) => (s.totals[index] ?? 0) > 0)
                      .map((s) => `${s.label} ${formatDetailedDuration(s.totals[index] ?? 0)}`)
                      .join(" · ");
                    const title = breakdown
                      ? `${fullDayLabel.format(day.start)}: ${formatDetailedDuration(totalMs)} total (${breakdown})`
                      : `${fullDayLabel.format(day.start)}: ${formatDetailedDuration(totalMs)} active work`;
                    const selected = selectedDay === day.start;
                    const heightPct = (totalMs / 3_600_000 / maxHours) * 100;
                    return (
                      <button
                        key={day.start}
                        type="button"
                        aria-label={title}
                        title={title}
                        aria-pressed={selected}
                        onClick={() => onSelectDay(day)}
                        className="group flex h-full min-w-0 items-end rounded-t-sm outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent"
                      >
                        {effectiveMode === "by_role" ? (
                          <span
                            aria-hidden="true"
                            className={`flex w-full flex-col-reverse overflow-hidden rounded-t-sm transition-opacity ${
                              selected ? "opacity-100 ring-1 ring-heading/40" : "opacity-85 group-hover:opacity-100"
                            }`}
                            style={{ height: `${heightPct}%`, minHeight: totalMs > 0 ? 2 : 0 }}
                          >
                            {roleSeries.map((series) => {
                              const value = series.totals[index] ?? 0;
                              if (value <= 0 || totalMs <= 0) return null;
                              return (
                                <span
                                  key={series.key}
                                  style={{
                                    height: `${(value / totalMs) * 100}%`,
                                    backgroundColor: series.color,
                                  }}
                                />
                              );
                            })}
                          </span>
                        ) : (
                          <span
                            aria-hidden="true"
                            className={`w-full rounded-t-sm transition-colors ${
                              selected ? "bg-accent" : "bg-[#b9d9ea] group-hover:bg-[#8bc0df]"
                            }`}
                            style={{ height: `${heightPct}%`, minHeight: totalMs > 0 ? 2 : 0 }}
                          />
                        )}
                      </button>
                    );
                  })}
                </div>
              </div>
              <div className="mt-2 grid grid-cols-[repeat(28,minmax(0,1fr))] gap-1 text-[11px] text-slate-500">
                {days.map((day, index) => (
                  <span
                    key={day.start}
                    className={`whitespace-nowrap ${index === days.length - 1 ? "justify-self-end" : ""}`}
                  >
                    {index % 7 === 0 || index === days.length - 1 ? dayLabel.format(day.start) : ""}
                  </span>
                ))}
              </div>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
