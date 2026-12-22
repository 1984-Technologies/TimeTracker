import {
    AlertTriangle,
    Brain,
    CheckCircle2,
    Clock,
    Layers,
    Laptop,
    Repeat,
} from "lucide-react";
import { AuthenticityCharts, ProjectTaskCharts } from "./AnalyticsCharts";
import { InfoTooltip } from "./InfoTooltip";
import { activityCategories } from "../analytics";
import { formatDateTime, formatDetailedDuration } from "../lib";
import type {
    AnalyticsReport,
    ConfidenceTimelinePoint,
    DetectorVerdict,
    HumanConfidenceDistribution,
    KinematicDistributions,
    TabLabel,
} from "../types";

interface AnalyticsOverviewProps {
    report: AnalyticsReport;
}

const detectorLabels: Record<string, string> = {
    bucket_cadence_detector: "Input rhythm & cadence",
    fitts_kinematic_detector: "Cursor movement physics",
    browser_behavior_detector: "Browser tab patterns",
};

function confidencePresentation(confidence: number | null) {
    if (confidence === null) return { pct: null, label: "Insufficient data", color: "text-slate-600" };
    const pct = Math.round(Math.max(0, Math.min(1, confidence)) * 100);
    const label = pct >= 80 ? "Natural behavior" : pct >= 50 ? "Needs review" : "Anomalous pattern";
    const color = pct >= 80 ? "text-emerald-700" : pct >= 50 ? "text-amber-700" : "text-red-700";
    return { pct, label, color };
}

function AuthenticityChecksBlock({ verdicts }: { verdicts: DetectorVerdict[] }) {
    const allFlags = verdicts.flatMap((verdict) =>
        verdict.flags.map((flag) => ({ ...flag, detector: verdict.detector })),
    );

    return (
        <div>
            <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                    Authenticity checks
                    <InfoTooltip
                        title="Authenticity checks"
                        text="Independent checks for input rhythm, cursor physics, and browser behavior. The overall human score reflects the strictest active check."
                    />
                </span>
                <div className="flex flex-wrap gap-2">
                    {verdicts.length === 0 ? (
                        <span className="text-xs text-slate-400">
                            Not enough input buckets yet (need at least 1 minute of input)
                        </span>
                    ) : (
                        verdicts.map((verdict) => (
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

            {verdicts.length === 0 ? (
                <p className="mt-3 text-sm text-slate-500">
                    Insufficient activity data to assess authenticity.
                </p>
            ) : allFlags.length === 0 ? (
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
    );
}

function AuthenticitySection({
    verdicts,
    confidenceTimeline,
    humanConfidenceDistribution,
    kinematicDistributions,
}: {
    verdicts: DetectorVerdict[];
    confidenceTimeline: ConfidenceTimelinePoint[];
    humanConfidenceDistribution: HumanConfidenceDistribution | null;
    kinematicDistributions: KinematicDistributions | null;
}) {
    return (
        <>
            <AuthenticityCharts
                confidenceTimeline={confidenceTimeline}
                humanConfidenceDistribution={humanConfidenceDistribution}
                kinematicDistributions={kinematicDistributions}
            />
            <div className="px-5 py-5 sm:px-6">
                <div className="border-t border-slate-200 pt-4">
                    <AuthenticityChecksBlock verdicts={verdicts} />
                </div>
            </div>
        </>
    );
}

export function AnalyticsOverview({ report }: AnalyticsOverviewProps) {
    const confidence = confidencePresentation(report.overall_human_confidence);
    const devices = report.devices ?? [];
    const multiDevice = devices.length >= 2;
    const flaggedDeviceCount = devices.filter(
        (device) =>
            device.overall_human_confidence !== null && device.overall_human_confidence < 0.8,
    ).length;

    const deepWorkShare =
        report.active_work_ms > 0
            ? Math.round((report.deep_work_ms / report.active_work_ms) * 100)
            : 0;

    const activeHours = report.active_work_ms / 3_600_000;
    const switchesPerHour =
        activeHours >= 0.05 ? Math.round(report.context_switches / activeHours) : null;

    const durations: Record<TabLabel, number> = {
        deep_work: report.deep_work_ms,
        communication: report.communication_ms,
        distraction: report.distraction_ms,
        uncategorized: report.uncategorized_ms,
    };
    const categories = (Object.keys(durations) as TabLabel[]).map((key) => {
        const [label, color] = activityCategories[key];
        return { key, label, color, ms: durations[key] };
    });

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

                <p className={`text-xs font-medium ${confidence.color}`}>
                    {confidence.label}
                    {confidence.pct !== null && ` (${confidence.pct}% human confidence)`}
                    {multiDevice && flaggedDeviceCount > 0 && (
                        <> · {flaggedDeviceCount}/{devices.length} devices flagged</>
                    )}
                </p>
            </div>

            {/* 4 карточки сводных метрик */}
            <div className="grid grid-cols-1 gap-x-6 px-5 pt-2 sm:grid-cols-2 lg:grid-cols-4 sm:px-6">
                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Active time</span>
                        <Clock className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.active_work_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {formatDetailedDuration(report.idle_time_ms)} idle, {formatDetailedDuration(report.total_tracked_ms)} tracked
                    </p>
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Work</span>
                        <Layers className="size-4 text-accent" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.deep_work_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {deepWorkShare}% of active time
                    </p>
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span className="inline-flex items-center gap-1">
                            Median focus streak
                            <InfoTooltip
                                title="Median focus streak"
                                text="Typical length of uninterrupted work or communication before going idle or switching to a distraction."
                            />
                        </span>
                        <Brain className="size-4 text-[#4f6fa8]" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {formatDetailedDuration(report.median_focus_streak_ms)}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        Longest work streak {formatDetailedDuration(report.longest_deep_work_streak_ms)}
                    </p>
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span className="inline-flex items-center gap-1">
                            Switches to distraction
                            <InfoTooltip
                                title="Switches to distraction"
                                text="Number of direct jumps from work or communication into a distraction app or site."
                            />
                        </span>
                        <Repeat className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report.context_switches}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {switchesPerHour !== null
                            ? `~${switchesPerHour} per active hour`
                            : "From work or communication"}
                    </p>
                </div>
            </div>

            {/* Распределение активного времени по категориям */}
            <div className="px-5 pt-5 sm:px-6">
                <div className="border-t border-slate-200 pt-4">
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
                <div className="border-t border-slate-200 pt-4">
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
            <ProjectTaskCharts report={report} />

            {multiDevice ? (
                <div className="space-y-4 px-5 py-5 sm:px-6">
                    <div className="border-t border-slate-200 pt-4">
                        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                            <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                Per-device authenticity &amp; cursor patterns
                                <InfoTooltip
                                    title="Per-device authenticity & cursor patterns"
                                    text="Each device is evaluated separately so automated input on one machine cannot hide behind human work on another."
                                />
                            </span>
                            <span className="text-xs text-slate-400">
                                {devices.length} active devices evaluated independently
                            </span>
                        </div>
                        <div className="space-y-4">
                            {devices.map((device) => {
                                const deviceConfidence = confidencePresentation(
                                    device.overall_human_confidence,
                                );
                                return (
                                    <div
                                        key={device.device_id}
                                        className="space-y-4 rounded-2xl border border-slate-200/80 bg-slate-50/40 p-4"
                                    >
                                        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200/70 pb-3">
                                            <div className="flex min-w-0 items-center gap-2">
                                                <Laptop
                                                    className="size-4 shrink-0 text-slate-500"
                                                    aria-hidden="true"
                                                />
                                                <span className="break-all font-mono text-xs font-semibold text-ink">
                                                    {device.device_id}
                                                </span>
                                                <span className="rounded-md bg-white px-2 py-0.5 text-[11px] text-slate-500">
                                                    {formatDetailedDuration(device.active_work_ms)} active
                                                </span>
                                            </div>
                                            <span className={`text-xs font-medium ${deviceConfidence.color}`}>
                                                {deviceConfidence.label}
                                                {deviceConfidence.pct !== null &&
                                                    ` (${deviceConfidence.pct}%)`}
                                            </span>
                                        </div>
                                        <AuthenticityCharts
                                            compact
                                            confidenceTimeline={device.confidence_timeline}
                                            humanConfidenceDistribution={
                                                device.human_confidence_distribution
                                            }
                                            kinematicDistributions={device.kinematic_distributions}
                                        />
                                        <div className="border-t border-slate-200/70 pt-3">
                                            <AuthenticityChecksBlock verdicts={device.verdicts} />
                                        </div>
                                    </div>
                                );
                            })}
                        </div>
                    </div>
                </div>
            ) : (
                <AuthenticitySection
                    verdicts={devices[0]?.verdicts ?? report.verdicts}
                    confidenceTimeline={
                        devices[0]?.confidence_timeline ?? report.confidence_timeline
                    }
                    humanConfidenceDistribution={
                        devices[0]?.human_confidence_distribution ??
                        report.human_confidence_distribution
                    }
                    kinematicDistributions={
                        devices[0]?.kinematic_distributions ?? report.kinematic_distributions
                    }
                />
            )}
        </section>
    );
}