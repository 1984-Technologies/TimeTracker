import {
    AlertTriangle,
    Brain,
    CheckCircle2,
    Clock,
    FolderKanban,
    Layers,
    Laptop,
    Repeat,
} from "lucide-react";
import { AuthenticityCharts, ProjectTaskCharts } from "./AnalyticsCharts";
import { InfoTooltip } from "./InfoTooltip";
import { activityCategories } from "../analytics";
import { formatDateTime, formatDetailedDuration } from "../lib";
import { formatRelativeDelta, formatShareDeltaPp } from "../roles";
import type {
    AnalyticsReport,
    ConfidenceTimelinePoint,
    DetectorVerdict,
    HumanConfidenceDistribution,
    KinematicDistributions,
    RoleBenchmark,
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
    const color = pct >= 80 ? "text-emerald-700" : pct >= 50 ? "text-amber-700" : "text-[#b42318]";
    return { pct, label, color };
}

function AuthenticityChecksBlock({ verdicts }: { verdicts: DetectorVerdict[] }) {
    const allFlags = verdicts.flatMap((verdict) =>
        verdict.flags.map((flag) => ({ ...flag, detector: verdict.detector })),
    );

    return (
        <div>
            <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-slate-500">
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
                                    <p className="text-xs font-semibold text-amber-900">
                                        {flag.code.replaceAll("_", " ").replace(/^./, (letter) => letter.toUpperCase())}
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
                <div>
                    <AuthenticityChecksBlock verdicts={verdicts} />
                </div>
            </div>
        </>
    );
}

export function AnalyticsConfidence({ report }: AnalyticsOverviewProps) {
    const confidence = confidencePresentation(report.overall_human_confidence);
    const devices = report.devices ?? [];
    const multiDevice = devices.length >= 2;
    const flaggedDeviceCount = devices.filter(
        (device) =>
            device.overall_human_confidence !== null && device.overall_human_confidence < 0.8,
    ).length;

    return (
        <p className={`text-xs font-medium ${confidence.color}`}>
            {confidence.label}
            {confidence.pct !== null && ` (${confidence.pct}% human confidence)`}
            {multiDevice && flaggedDeviceCount > 0 && <> · {flaggedDeviceCount}/{devices.length} devices flagged</>}
        </p>
    );
}

function SummaryPlaceholder({ className }: { className: string }) {
    return <span aria-hidden="true" className={`inline-block h-[0.75em] max-w-full rounded bg-slate-200 align-middle motion-safe:animate-pulse ${className}`} />;
}

export function AnalyticsSummary({
    report,
    roleBenchmark,
    benchmarkPending,
}: { report?: AnalyticsReport; roleBenchmark?: RoleBenchmark | null; benchmarkPending?: boolean }) {
    const deepWorkShare =
        report && report.active_work_ms > 0
            ? Math.round((report.deep_work_ms / report.active_work_ms) * 100)
            : 0;

    const activeHours = (report?.active_work_ms ?? 0) / 3_600_000;
    const switchesPerHour =
        report && activeHours >= 0.05 ? report.context_switches / activeHours : null;
    const roundedSwitchesPerHour = switchesPerHour !== null ? Math.round(switchesPerHour) : null;
    const showBenchmark = Boolean(roleBenchmark && roleBenchmark.active_member_count >= 2);
    const showBenchmarkValues = Boolean(report && !benchmarkPending);
    const workShareDelta =
        showBenchmark && roleBenchmark && report && report.active_work_ms > 0
            ? formatShareDeltaPp(
                  report.deep_work_ms / report.active_work_ms,
                  roleBenchmark.median_deep_work_share,
              )
            : null;
    const activeDelta =
        showBenchmark && roleBenchmark && report && report.active_work_ms > 0
            ? formatRelativeDelta(report.active_work_ms, roleBenchmark.median_active_work_ms)
            : null;
    const streakDelta =
        showBenchmark && roleBenchmark && report && report.median_focus_streak_ms > 0
            ? formatRelativeDelta(
                  report.median_focus_streak_ms,
                  roleBenchmark.median_focus_streak_ms,
              )
            : null;

    const durations: Record<TabLabel, number | undefined> = {
        deep_work: report?.deep_work_ms,
        communication: report?.communication_ms,
        distraction: report?.distraction_ms,
        uncategorized: report?.uncategorized_ms,
    };
    const categories = (Object.keys(durations) as TabLabel[]).map((key) => {
        const [label, color] = activityCategories[key];
        return { key, label, color, ms: durations[key] };
    });

    return (
        <section
            aria-label="Behavioral analytics"
            aria-busy={!report}
            className="mb-6 overflow-hidden border-t border-black/10"
        >
            {/* 4 карточки сводных метрик */}
            <div className="grid grid-cols-1 gap-x-6 px-5 pt-2 sm:grid-cols-2 lg:grid-cols-4 sm:px-6">
                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Work</span>
                        <Layers className="size-4 text-accent" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report ? formatDetailedDuration(report.deep_work_ms) : <SummaryPlaceholder className="w-24" />}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {report ? `${deepWorkShare}% of active time` : <SummaryPlaceholder className="w-28" />}
                    </p>
                    {showBenchmark && roleBenchmark && (
                        <p className="mt-1 flex min-h-4 items-center gap-1 text-[11px] text-slate-500">
                            {showBenchmarkValues ? (
                                <span>
                                    {roleBenchmark.role} median: {Math.round(roleBenchmark.median_deep_work_share * 100)}%
                                    {workShareDelta && ` (${workShareDelta})`}
                                </span>
                            ) : <SummaryPlaceholder className="w-24" />}
                            <InfoTooltip
                                title={`${roleBenchmark.role} median`}
                                text={`Compared against ${roleBenchmark.active_member_count} active members with the ${roleBenchmark.role} role over the exact same date range.`}
                            />
                        </p>
                    )}
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span>Active time</span>
                        <Clock className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report ? formatDetailedDuration(report.active_work_ms) : <SummaryPlaceholder className="w-24" />}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {report
                            ? `${formatDetailedDuration(report.idle_time_ms)} idle, ${formatDetailedDuration(report.total_tracked_ms)} tracked`
                            : <SummaryPlaceholder className="w-40" />}
                    </p>
                    {showBenchmark && roleBenchmark && (
                        <p className="mt-1 text-[11px] text-slate-500">
                            {showBenchmarkValues
                                ? `${roleBenchmark.role} median: ${formatDetailedDuration(roleBenchmark.median_active_work_ms)}${activeDelta ? ` (${activeDelta})` : ""}`
                                : <SummaryPlaceholder className="w-24" />}
                        </p>
                    )}
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 sm:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span className="inline-flex items-center gap-1">
                            Avg. focus streak
                            <InfoTooltip
                                title="Avg. focus streak"
                                text="Median length of uninterrupted work or communication before going idle or switching to a distraction."
                            />
                        </span>
                        <Brain className="size-4 text-accent" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report ? formatDetailedDuration(report.median_focus_streak_ms) : <SummaryPlaceholder className="w-20" />}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {report
                            ? `Longest work streak ${formatDetailedDuration(report.longest_deep_work_streak_ms)}`
                            : <SummaryPlaceholder className="w-40" />}
                    </p>
                    {showBenchmark && roleBenchmark && (
                        <p className="mt-1 text-[11px] text-slate-500">
                            {showBenchmarkValues
                                ? `${roleBenchmark.role} median: ${formatDetailedDuration(roleBenchmark.median_focus_streak_ms)}${streakDelta ? ` (${streakDelta})` : ""}`
                                : <SummaryPlaceholder className="w-24" />}
                        </p>
                    )}
                </div>

                <div className="min-w-0 border-b border-slate-200 py-3 last:border-b-0 lg:border-b-0">
                    <div className="flex items-center justify-between text-xs font-medium text-slate-500">
                        <span className="inline-flex items-center gap-1">
                            Distractions
                            <InfoTooltip
                                title="Distractions"
                                text="Number of direct jumps from work or communication into a distraction app or site."
                            />
                        </span>
                        <Repeat className="size-4 text-slate-400" aria-hidden="true" />
                    </div>
                    <p className="mt-2 text-2xl font-semibold tracking-tight text-ink">
                        {report ? report.context_switches : <SummaryPlaceholder className="w-10" />}
                    </p>
                    <p className="mt-1 text-xs text-slate-400">
                        {report
                            ? (roundedSwitchesPerHour !== null
                                ? `~${roundedSwitchesPerHour} per active hour`
                                : "From work or communication")
                            : <SummaryPlaceholder className="w-28" />}
                    </p>
                    {showBenchmark && roleBenchmark && roleBenchmark.median_switches_per_hour !== null && (
                        <p className="mt-1 text-[11px] text-slate-500">
                            {showBenchmarkValues
                                ? `${roleBenchmark.role} median: ~${Math.round(roleBenchmark.median_switches_per_hour)}/h`
                                : <SummaryPlaceholder className="w-24" />}
                        </p>
                    )}
                </div>
            </div>

            {/* Распределение активного времени по категориям */}
            <div className="px-5 pt-5 sm:px-6">
                <div className="border-t border-slate-200 pt-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold text-slate-500">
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
                                    <span className="min-w-[9ch] whitespace-nowrap text-slate-400">
                                        {cat.ms === undefined
                                            ? <SummaryPlaceholder className="w-10" />
                                            : formatDetailedDuration(cat.ms)}
                                    </span>
                                </div>
                            ))}
                        </div>
                    </div>

                    <div className={`mt-3 flex h-3 w-full overflow-hidden rounded-full ${report ? "bg-slate-100" : "bg-slate-200 motion-safe:animate-pulse"}`}>
                        {report && report.active_work_ms > 0 &&
                            categories.map((cat) => {
                                if (cat.ms === undefined) return null;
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

            
        </section>
    );
}

export function AnalyticsOverview({ report }: AnalyticsOverviewProps) {
    const devices = report.devices ?? [];
    const multiDevice = devices.length >= 2;

    return (
        <section aria-label="Behavioral analytics details" className="mb-6 overflow-hidden border-t border-black/10">
            <div className="flex items-center gap-3 border-t border-slate-100 px-5 py-5 sm:px-6">
                <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent">
                    <Brain className="size-5" aria-hidden="true" />
                </span>
                <h2 className="font-semibold tracking-tight">Human-likeness metrics</h2>
            </div>

            {multiDevice ? (
                <div className="space-y-4 px-5 py-5 sm:px-6">
                    <div className="border-t border-slate-200 pt-4">
                        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                            <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-slate-500">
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
                                        className="space-y-4 py-4"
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
                                        <div className="pt-3">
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
            <div className="flex flex-col gap-4 border-t border-black/10 px-5 py-5 sm:flex-row sm:items-center sm:justify-between sm:px-6">
                <div className="flex items-center gap-3">
                    <span className="grid size-10 shrink-0 place-items-center rounded-xl bg-accent/10 text-accent">
                        <FolderKanban className="size-5" aria-hidden="true" />
                    </span>
                    <h2 className="font-semibold tracking-tight">Projects</h2>
                </div>
                <span className="text-xs text-slate-400">
                    {report.projects.length} {report.projects.length === 1 ? "project" : "projects"} detected
                </span>
            </div>
            <div className="px-5 pt-5 sm:px-6">
                <div>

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
        </section>
    );
}
