import { CalendarRange } from "lucide-react";
import { formatDetailedDuration } from "../lib";
import type { DailyWork } from "../workDays";
import { ErrorState, LoadingState } from "./Feedback";
import { InfoTooltip } from "./InfoTooltip";

const dayLabel = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const fullDayLabel = new Intl.DateTimeFormat(undefined, { dateStyle: "full" });

export function DailyWorkChart({ days, boundary, onBoundaryChange, selectedDay, onSelectDay, pending, error }: {
  days: DailyWork[];
  boundary: string;
  onBoundaryChange: (value: string) => void;
  selectedDay: number | null;
  onSelectDay: (day: DailyWork) => void;
  pending: boolean;
  error: Error | null;
}) {
  const maxHours = Math.max(4, Math.ceil(Math.max(...days.map((day) => day.workMs / 3_600_000), 0) / 4) * 4);

  return (
    <section aria-label="Daily work hours" className="mb-6 border-t border-black/10 px-4 py-5 sm:px-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <CalendarRange className="size-5 text-accent" aria-hidden="true" />
          <div>
            <h2 className="font-semibold">Daily work hours</h2>
          </div>
        </div>
        <label className="flex items-center gap-2 text-sm text-slate-600">
          <span className="inline-flex items-center gap-1">
            Day starts at
            <InfoTooltip
              title="Day starts at"
              text="Sets when a work day rolls over (default 04:00 so late-night work before 4 AM stays on the previous day)."
            />
          </span>
          <input type="time" value={boundary} required
            onChange={(event) => { if (event.currentTarget.value) onBoundaryChange(event.currentTarget.value); }}
            className="rounded-md border border-slate-300 bg-white px-2 py-1 text-sm text-ink" />
        </label>
      </div>
      {pending ? <LoadingState label="Loading daily work hours…" /> : error ? <ErrorState error={error} /> : (
        <div className="mt-4 overflow-x-auto pb-1 pt-2">
          <div className="grid min-w-[610px] grid-cols-[2.5rem_minmax(0,1fr)] gap-x-2">
            <div className="relative h-40 text-xs tabular-nums text-slate-500" aria-hidden="true">
              {[0, 1, 2, 3, 4].map((tick) => (
                <span key={tick} className="absolute right-0 -translate-y-1/2" style={{ top: `${tick * 25}%` }}>
                  {maxHours * (4 - tick) / 4}h
                </span>
              ))}
            </div>
            <div>
              <div className="relative h-40">
                {[0, 1, 2, 3, 4].map((tick) => (
                  <div key={tick} aria-hidden="true" className="pointer-events-none absolute inset-x-0 border-t border-slate-200" style={{ top: `${tick * 25}%` }} />
                ))}
                <div className="relative grid h-full grid-cols-[repeat(28,minmax(0,1fr))] gap-1">
                  {days.map((day) => {
                    const label = `${fullDayLabel.format(day.start)}: ${formatDetailedDuration(day.workMs)} active work`;
                    const selected = selectedDay === day.start;
                    return (
                      <button key={day.start} type="button" aria-label={label} title={label} aria-pressed={selected}
                        onClick={() => onSelectDay(day)}
                        className="group flex h-full min-w-0 items-end rounded-t-sm outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent">
                        <span aria-hidden="true" className={`w-full rounded-t-sm transition-colors ${selected ? "bg-accent" : "bg-[#b9d9ea] group-hover:bg-[#8bc0df]"}`}
                          style={{ height: `${day.workMs / 3_600_000 / maxHours * 100}%`, minHeight: day.workMs > 0 ? 2 : 0 }} />
                      </button>
                    );
                  })}
                </div>
              </div>
              <div className="mt-2 grid grid-cols-[repeat(28,minmax(0,1fr))] gap-1 text-[11px] text-slate-500">
                {days.map((day, index) => (
                  <span key={day.start} className={`whitespace-nowrap ${index === days.length - 1 ? "justify-self-end" : ""}`}>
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
