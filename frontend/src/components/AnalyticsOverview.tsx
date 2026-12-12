import {
    AlertTriangle,
    Brain,
    CheckCircle2,
    Clock,
    Layers,
    Repeat,
    ShieldAlert,
    ShieldCheck,
} from "lucide-react";
import { formatDateTime } from "../lib";
import type { AnalyticsReport } from "../types";
import { AnalyticsCharts } from "./AnalyticsCharts";

interface AnalyticsOverviewProps {
    report: AnalyticsReport;
}

const detectorLabels: Record<string, string> = {
    bucket_cadence_detector: "Input cadence & rhythm",
    fitts_kinematic_detector: "Cursor kinematics (Fitts' Law)",
    browser_behavior_detector: "Browser behavior",
};

function formatDetailedDuration(ms: number): string {
    if (!Number.isFinite(ms) || ms <= 0) return "0s";
    const totalSeconds = Math.round(ms / 1000);
    if (totalSeconds < 60) return `${totalSeconds}s`;

    const totalMinutes = Math.floor(totalSeconds / 60);
    const seconds = totalSeconds % 60;
    if (totalMinutes < 60) {
        return seconds === 0 ? `${totalMinutes}m` : `${totalMinutes}m ${seconds}s`;
    }

    const hours = Math.floor(totalMinutes / 60);
    const minutes = totalMinutes % 60;
    return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
}

function confidencePresentation(confidence: number | null) {
    if (confidence === null) {
        return {
            pct: null,
            label: "Need ≥1 min of input",
            badgeClass: "border-slate-200 bg-slate-50 text-slate-600",
            Icon: Clock,
        };
    }
    const pct = Math.round(Math.max(0, Math.min(1, confidence)) * 100);
    if (pct >= 80) {
        return {
            pct,
            label: "Natural behavior",
            badgeClass: "border-emerald-200 bg-emerald-50 text-emerald-800",
            Icon: ShieldCheck,
        };
    }
    if (pct >= 50) {
        return {
            pct,
            label: "Needs review",
            badgeClass: "border-amber-200 bg-amber-50 text-amber-800",
            Icon: ShieldAlert,
        };
    }
    return {
        pct,
        label: "Anomalous pattern",
        badgeClass: "border-red-200 bg-red-50 text-red-800",
        Icon: ShieldAlert,
    };
}

export function AnalyticsOverview({ report }: AnalyticsOverviewProps) {
    const confidence = confidencePresentation(report.overall_human_confidence);
    const ConfidenceIcon = confidence.Icon;

    const deepWorkShare =
        report.active_work_ms > 0
            ? Math.round((report.deep_work_ms / report.active_work_ms) * 100)
            : 0;

    const activeHours = report.active_work_ms / 3_600_000;
    const switchesPerHour =
        activeHours >= 0.05 ? Math.round(report.context_switches / activeHours) : null;

    const categories = [
        {
            key: "deep",
            label: "Deep work",
            ms: report.deep_work_ms,
            color: "#237a63",
        },
        {
            key: "comm",
            label: "Communication",
            ms: report.communication_ms,
            color: "#4f6fa8",
        },
        {
            key: "distraction",
            label: "Distraction",
            ms: report.distraction_ms,
            color: "#c75d69",
        },
        {
            key: "uncategorized",
            label: "Uncategorized",
            ms: report.uncategorized_ms,
            color: "#94a3b8",
        },
    ];

    const allFlags = report.verdicts.flatMap((verdict) =>
        verdict.flags.map((flag) => ({ ...flag, detector: verdict.detector })),
    );

    return (
        <section
            aria-label="Behavioral analytics"
            className="mb-6 overflow-hidden border-t border-black/10"
        >
            {/* Шапка секции + бейдж достоверности */}
            <div className="flex flex-col gap-4 border-b border-slate-100 px-5 py-5 sm:flex-row sm:items-center sm:justify-between sm:px-6">
                <div className="flex gap-3">
          <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-emerald-50 text-accent">
            <Brain className="size-5" aria-hidden="true" />
          </span>
                    <div>
                        <h2 className="font-semibold tracking-tight">Behavioral analytics</h2>
                        <p className="mt-0.5 text-xs text-slate-500">
                            Focus structure, category breakdown &amp; input authenticity
                        </p>
                    </div>
                </div>

                <div
                    className={`inline-flex w-fit items-center gap-2 rounded-xl border px-3.5 py-2 text-xs font-semibold ${confidence.badgeClass}`}
                >
                    <ConfidenceIcon className="size-4 shrink-0" aria-hidden="true" />
                    <span>
                        {confidence.pct !== null
                            ? `${confidence.pct}% human confidence`
                            : "Insufficient data"}
                    </span>
                    <span className="opacity-70">· {confidence.label}</span>
                </div>
            </div>

            {/* 4 карточки сводных метрик */}
            <div className="grid grid-cols-1 gap-4 px-5 pt-5 sm:grid-cols-2 lg:grid-cols-4 sm:px-6">
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Active work</span>
                        <Clock className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.active_work_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {formatDetailedDuration(report.idle_time_ms)} idle ·{" "}
                        {formatDetailedDuration(report.total_tracked_ms)} tracked
                    </p>
                </div>

                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Deep work</span>
                        <Layers className="size-4 text-accent" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.deep_work_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {deepWorkShare}% of active work time
                    </p>
                </div>

                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Median focus streak</span>
                        <Brain className="size-4 text-[#4f6fa8]" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.median_focus_streak_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        Longest deep-work flow: {formatDetailedDuration(report.longest_deep_work_streak_ms)}
                    </p>
                </div>

                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Context switches</span>
                        <Repeat className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report.context_switches}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {switchesPerHour !== null
                            ? `~${switchesPerHour} switches / active hour`
                            : "Window & tab transitions"}
                    </p>
                </div>
            </div>

            {/* Распределение активного времени по категориям */}
            <div className="px-5 pt-5 sm:px-6">
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wider text-slate-500">
              Time distribution
            </span>
                        <div className="flex flex-wrap gap-x-4 gap-y-1.5 text-xs text-slate-600">
                            {categories.map((cat) => (
                                <div key={cat.key} className="flex items-center gap-1.5">
                  <span
                      className="size-2.5 rounded-sm"
                      style={{ backgroundColor: cat.color }}
                      aria-hidden="true"
                  />
                                    <span className="font-medium text-slate-700">{cat.label}</span>
                                    <span className="text-slate-400">{formatDetailedDuration(cat.ms)}</span>
                                </div>
                            ))}
                        </div>
                    </div>

                    <div className="mt-3 flex h-3 w-full overflow-hidden rounded-full bg-slate-100">
                        {report.active_work_ms > 0 &&
                            categories.map((cat) => {
                                const widthPct = (cat.ms / report.active_work_ms) * 100;
                                if (widthPct <= 0) return null;
                                return (
                                    <div
                                        key={cat.key}
                                        style={{ width: `${widthPct}%`, backgroundColor: cat.color }}
                                        title={`${cat.label}: ${formatDetailedDuration(cat.ms)} (${Math.round(widthPct)}%)`}
                                    />
                                );
                            })}
                    </div>
                </div>
            </div>

            
            {/* Разбивка Deep Work по проектам */}
            <div className="px-5 pt-5 sm:px-6">
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wider text-slate-500">
              Projects
            </span>
                        <span className="text-xs text-slate-400">
              {report.projects.length}{" "}
                            {report.projects.length === 1 ? "project" : "projects"} detected
            </span>
                    </div>

                    {report.projects.length === 0 ? (
                        <p className="mt-3 text-xs text-slate-400">
                            No named repositories or IDE workspaces detected in window titles for this range.
                        </p>
                    ) : (
                        <ul className="mt-3 space-y-2.5">
                            {report.projects.map((item) => {
                                const base = report.deep_work_ms > 0 ? report.deep_work_ms : report.active_work_ms;
                                const pct = base > 0 ? Math.min(100, Math.round((item.duration_ms / base) * 100)) : 0;
                                return (
                                    <li key={item.project} className="space-y-1">
                                        <div className="flex items-center justify-between text-xs">
                                            <span className="font-mono font-medium text-slate-800">{item.project}</span>
                                            <span className="text-slate-500">
                        {formatDetailedDuration(item.duration_ms)}{" "}
                                                <span className="text-slate-400">({pct}%)</span>
                      </span>
                                        </div>
                                        <div className="h-2 w-full overflow-hidden rounded-full bg-slate-100">
                                            <div
                                                className="h-full rounded-full bg-accent transition-all"
                                                style={{ width: `${pct}%` }}
                                            />
                                        </div>
                                    </li>
                                );
                            })}
                        </ul>
                    )}
                </div>
            </div>

            <AnalyticsCharts report={report} />

            {/* Вердикты детекторов и список аномалий */}
            <div className="px-5 py-5 sm:px-6">
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold uppercase tracking-wider text-slate-500">
              Authenticity checks
            </span>
                        <div className="flex flex-wrap gap-2">
                            {report.verdicts.length === 0 ? (
                                <span className="text-xs text-slate-400">
                  Not enough input buckets yet (need at least 1 minute of input)
                </span>
                            ) : (
                                report.verdicts.map((verdict) => (
                                    <span
                                        key={verdict.detector}
                                        className="rounded-lg bg-slate-100 px-2.5 py-1 text-xs font-medium text-slate-700"
                                    >
                    {detectorLabels[verdict.detector] ?? verdict.detector}:{" "}
                                        <strong>{Math.round(verdict.human_confidence * 100)}%</strong>
                  </span>
                                ))
                            )}
                        </div>
                    </div>

                    {allFlags.length === 0 ? (
                        <div className="mt-3 flex items-center gap-2 text-sm text-emerald-700">
                            <CheckCircle2 className="size-4 shrink-0" aria-hidden="true" />
                            <span>
                No periodic jigglers or synthetic input patterns detected in this range.
              </span>
                        </div>
                    ) : (
                        <ul className="mt-3 space-y-2">
                            {allFlags.map((flag, idx) => (
                                <li
                                    key={`${flag.code}-${flag.start}-${idx}`}
                                    className="flex flex-col gap-1 rounded-xl border border-amber-200/80 bg-amber-50/70 p-3 text-sm sm:flex-row sm:items-start sm:justify-between"
                                >
                                    <div className="flex items-start gap-2.5">
                                        <AlertTriangle
                                            className="mt-0.5 size-4 shrink-0 text-amber-700"
                                            aria-hidden="true"
                                        />
                                        <div>
                                            <p className="font-mono text-xs font-semibold text-amber-900">
                                                {flag.code}
                                            </p>
                                            <p className="mt-0.5 text-xs text-amber-900/90">
                                                {flag.description}
                                            </p>
                                        </div>
                                    </div>
                                    <span className="shrink-0 font-mono text-[11px] text-amber-800">
                    {formatDateTime(flag.start)} — {formatDateTime(flag.end)}
                  </span>
                                </li>
                            ))}
                        </ul>
                    )}
                </div>
            </div>
        </section>
    );
}