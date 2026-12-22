import { useMemo, useState } from "react";
import {
    Area,
    AreaChart,
    Bar,
    BarChart,
    CartesianGrid,
    Cell,
    ReferenceLine,
    ResponsiveContainer,
    Tooltip,
    XAxis,
    YAxis,
} from "recharts";
import { formatDetailedDuration } from "../lib";
import { InfoTooltip } from "./InfoTooltip";
import type {
    AnalyticsReport,
    ConfidenceTimelinePoint,
    DistributionPoint,
    HumanConfidenceDistribution,
    KinematicDistributionBucket,
    KinematicDistributions,
} from "../types";

interface AnalyticsChartsProps {
    report: AnalyticsReport;
}

interface AuthenticityChartsProps {
    confidenceTimeline: ConfidenceTimelinePoint[];
    humanConfidenceDistribution: HumanConfidenceDistribution | null;
    kinematicDistributions: KinematicDistributions | null;
    compact?: boolean;
}

function formatShortTime(iso: string): string {
    return new Intl.DateTimeFormat(undefined, {
        hour: "2-digit",
        minute: "2-digit",
    }).format(new Date(iso));
}

function formatPct(value: number): string {
    return `${Math.round(Math.max(0, Math.min(1, value)) * 100)}%`;
}

function tailProbabilityAtPct(points: DistributionPoint[], thresholdPct: number): number {
    if (points.length === 0) return 0;
    const exact = points.find((pt) => Math.round(pt.x * 100) === thresholdPct);
    if (exact) return exact.prob_at_least;
    const target = thresholdPct / 100;
    let closest = points[0];
    for (const pt of points) {
        if (Math.abs(pt.x - target) < Math.abs(closest.x - target)) {
            closest = pt;
        }
    }
    return closest.prob_at_least;
}

function ShareThresholdControl({
    thresholdPct,
    onChange,
    activeWorkMs,
    points,
    accentColor,
}: {
    thresholdPct: number;
    onChange: (pct: number) => void;
    activeWorkMs: number;
    points: DistributionPoint[];
    accentColor: string;
}) {
    const tailProb = tailProbabilityAtPct(points, thresholdPct);
    const thresholdMs = Math.round((thresholdPct / 100) * activeWorkMs);

    return (
        <div className="mt-3 flex flex-col gap-2 rounded-xl border border-slate-200/70 bg-slate-50/60 px-3 py-2.5 sm:flex-row sm:items-center sm:justify-between">
            <label className="flex flex-1 items-center gap-3 text-xs text-slate-600">
                <span className="shrink-0 font-medium text-slate-700">Check at least</span>
                <input
                    type="range"
                    min={0}
                    max={100}
                    step={5}
                    value={thresholdPct}
                    onChange={(event) => onChange(Number(event.target.value))}
                    style={{ accentColor }}
                    className="h-1.5 w-full max-w-52 cursor-pointer"
                />
            </label>
            <span className="text-xs font-medium text-slate-700">
                Chance of ≥ {thresholdPct}% ({formatDetailedDuration(thresholdMs)}):{" "}
                <strong style={{ color: accentColor }}>{formatPct(tailProb)}</strong>
            </span>
        </div>
    );
}

function TimelineTooltip({
    active,
    payload,
}: {
    active?: boolean;
    payload?: Array<{ payload?: ConfidenceTimelinePoint & { label: string; pct: number } }>;
}) {
    const item = payload?.[0]?.payload;
    if (!active || !item) return null;

    return (
        <div className="rounded-xl border border-slate-200 bg-white px-3 py-2 text-xs shadow-lg shadow-slate-900/10">
            <p className="font-semibold text-ink">
                {formatShortTime(item.start)} – {formatShortTime(item.end)}
            </p>
            <p className="mt-1 text-slate-600">
                Human likelihood: <strong className="text-ink">{item.pct}%</strong> ·{" "}
                {item.bucket_count} {item.bucket_count === 1 ? "sample" : "samples"}
            </p>
            {item.flag_codes.length > 0 && (
                <p className="mt-1 font-mono text-[11px] text-red-700">
                    {item.flag_codes.join(", ")}
                </p>
            )}
        </div>
    );
}

function CurveTooltip({
    active,
    payload,
    xLabel,
}: {
    active?: boolean;
    payload?: Array<{ payload?: { xPct: number; densityPct: number; tailPct: number } }>;
    xLabel: string;
}) {
    const item = payload?.[0]?.payload;
    if (!active || !item) return null;

    return (
        <div className="rounded-xl border border-slate-200 bg-white px-3 py-2 text-xs shadow-lg shadow-slate-900/10">
            <p className="font-semibold text-ink">
                {xLabel}: {item.xPct}%
            </p>
            <p className="mt-1 text-slate-600">
                Relative likelihood: <strong className="text-ink">{item.densityPct}%</strong>
            </p>
            <p className="text-slate-600">
                Chance of at least {item.xPct}%:{" "}
                <strong className="text-ink">{item.tailPct}%</strong>
            </p>
        </div>
    );
}

function KinematicHistogramCard({
    title,
    subtitle,
    helpText,
    bins,
}: {
    title: string;
    subtitle: string;
    helpText: string;
    bins: KinematicDistributionBucket[];
}) {
    return (
        <div className="rounded-xl border border-slate-200/70 bg-slate-50/40 p-3">
            <div className="mb-2 flex items-baseline justify-between gap-2">
                <span className="inline-flex items-center gap-1 text-xs font-semibold text-slate-700">
                    {title}
                    <InfoTooltip title={title} text={helpText} />
                </span>
                <span className="text-[11px] text-slate-400">{subtitle}</span>
            </div>
            <div className="h-36 w-full">
                <ResponsiveContainer width="100%" height="100%">
                    <BarChart data={bins} margin={{ top: 6, right: 6, left: -24, bottom: 0 }}>
                        <CartesianGrid vertical={false} stroke="#e2e8f0" strokeDasharray="3 4" />
                        <XAxis
                            dataKey="label"
                            axisLine={false}
                            tickLine={false}
                            tick={{ fill: "#64748b", fontSize: 10 }}
                        />
                        <YAxis
                            allowDecimals={false}
                            axisLine={false}
                            tickLine={false}
                            tick={{ fill: "#94a3b8", fontSize: 10 }}
                        />
                        <Tooltip
                            cursor={{ fill: "rgba(15, 23, 42, 0.04)" }}
                            formatter={(value) => [`${Number(value)} samples`, "Count"]}
                            contentStyle={{
                                border: "1px solid #e2e8e5",
                                borderRadius: "10px",
                                fontSize: "12px",
                            }}
                        />
                        <Bar dataKey="count" radius={[4, 4, 0, 0]} isAnimationActive={false}>
                            {bins.map((entry) => (
                                <Cell
                                    key={entry.label}
                                    fill={entry.is_human_zone ? "#237a63" : "#d97706"}
                                />
                            ))}
                        </Bar>
                    </BarChart>
                </ResponsiveContainer>
            </div>
        </div>
    );
}

export function AuthenticityCharts({
    confidenceTimeline,
    humanConfidenceDistribution,
    kinematicDistributions,
    compact = false,
}: AuthenticityChartsProps) {
    const timelineData = useMemo(
        () =>
            confidenceTimeline.map((pt) => ({
                ...pt,
                label: formatShortTime(pt.start),
                pct: Math.round(Math.max(0, Math.min(1, pt.human_probability)) * 100),
            })),
        [confidenceTimeline],
    );

    const betaData = useMemo(
        () =>
            humanConfidenceDistribution?.curve.map((pt) => ({
                xPct: Math.round(pt.x * 100),
                densityPct: Math.round(pt.density * 100),
                tailPct: Math.round(pt.prob_at_least * 100),
            })) ?? [],
        [humanConfidenceDistribution],
    );

    const hasAnything =
        timelineData.length > 0 || betaData.length > 0 || kinematicDistributions !== null;

    if (!hasAnything) {
        return null;
    }

    return (
        <div className={compact ? "space-y-4" : "space-y-5 px-5 pt-5 sm:px-6"}>
            {(timelineData.length > 0 || humanConfidenceDistribution !== null) && (
                <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
                    {timelineData.length > 0 && (
                        <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                            <div className="flex flex-wrap items-center justify-between gap-2">
                                <div>
                                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                        Human activity over time
                                        <InfoTooltip
                                            title="Human activity over time"
                                            text="Tracks how natural mouse and keyboard input looks across the session. Near 100% means normal human work; drops mark intervals where automated scripts, jigglers, or synthetic cursor patterns were flagged."
                                            details="Dashed lines show 80% (natural) and 50% (anomalous). Hover any point to see which check triggered."
                                        />
                                    </span>
                                    <p className="mt-0.5 text-xs text-slate-400">
                                        Likelihood that input is human in each interval
                                    </p>
                                </div>
                                <span className="rounded-lg bg-slate-100 px-2 py-1 text-[11px] font-medium text-slate-600">
                                    {timelineData.length}{" "}
                                    {timelineData.length === 1 ? "interval" : "intervals"}
                                </span>
                            </div>
                            <div className="mt-3 h-52 w-full">
                                <ResponsiveContainer width="100%" height="100%">
                                    <AreaChart
                                        data={timelineData}
                                        margin={{ top: 10, right: 12, left: -18, bottom: 0 }}
                                    >
                                        <CartesianGrid
                                            vertical={false}
                                            stroke="#e8ece9"
                                            strokeDasharray="3 5"
                                        />
                                        <XAxis
                                            dataKey="label"
                                            axisLine={false}
                                            tickLine={false}
                                            minTickGap={24}
                                            tick={{ fill: "#64748b", fontSize: 11 }}
                                        />
                                        <YAxis
                                            domain={[0, 100]}
                                            axisLine={false}
                                            tickLine={false}
                                            tickFormatter={(v) => `${v}%`}
                                            tick={{ fill: "#94a3b8", fontSize: 11 }}
                                        />
                                        <ReferenceLine
                                            y={80}
                                            stroke="#237a63"
                                            strokeDasharray="3 3"
                                            strokeOpacity={0.5}
                                        />
                                        <ReferenceLine
                                            y={50}
                                            stroke="#d97706"
                                            strokeDasharray="3 3"
                                            strokeOpacity={0.5}
                                        />
                                        <Tooltip content={<TimelineTooltip />} />
                                        <Area
                                            type="stepAfter"
                                            dataKey="pct"
                                            stroke="#237a63"
                                            strokeWidth={2}
                                            fill="#237a63"
                                            fillOpacity={0.14}
                                            isAnimationActive={false}
                                        />
                                    </AreaChart>
                                </ResponsiveContainer>
                            </div>
                        </div>
                    )}

                    {humanConfidenceDistribution && (
                        <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                            <div className="flex flex-wrap items-center justify-between gap-2">
                                <div>
                                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                        Human confidence range
                                        <InfoTooltip
                                            title="Human confidence range"
                                            text="Shows how certain the system is about the overall human score. A narrow peak near 100% means high certainty from plenty of input; a wider curve means fewer samples so the estimate is less certain."
                                            details={`Model: Beta(${humanConfidenceDistribution.alpha.toFixed(1)}, ${humanConfidenceDistribution.beta.toFixed(1)}). The likely range covers the central 80% probability interval.`}
                                        />
                                    </span>
                                    <p className="mt-0.5 text-xs text-slate-400">
                                        Estimated overall score and certainty from observed input
                                    </p>
                                </div>
                                <div className="flex flex-wrap gap-1.5 text-[11px] font-medium">
                                    <span className="rounded-lg bg-slate-100 px-2 py-1 text-slate-700">
                                        Estimate {formatPct(humanConfidenceDistribution.mean)}
                                    </span>
                                    <span className="rounded-lg bg-slate-100 px-2 py-1 text-slate-700">
                                        Likely range: {formatPct(humanConfidenceDistribution.p10)}–
                                        {formatPct(humanConfidenceDistribution.p90)}
                                    </span>
                                    <span className="rounded-lg bg-slate-100 px-2 py-1 text-slate-500">
                                        {humanConfidenceDistribution.sample_buckets} samples
                                    </span>
                                </div>
                            </div>
                            <div className="mt-3 h-52 w-full">
                                <ResponsiveContainer width="100%" height="100%">
                                    <AreaChart
                                        data={betaData}
                                        margin={{ top: 10, right: 12, left: -18, bottom: 0 }}
                                    >
                                        <CartesianGrid
                                            vertical={false}
                                            stroke="#e8ece9"
                                            strokeDasharray="3 5"
                                        />
                                        <XAxis
                                            dataKey="xPct"
                                            axisLine={false}
                                            tickLine={false}
                                            tickFormatter={(v) => `${v}%`}
                                            tick={{ fill: "#64748b", fontSize: 11 }}
                                        />
                                        <YAxis
                                            domain={[0, 100]}
                                            axisLine={false}
                                            tickLine={false}
                                            tickFormatter={(v) => `${v}%`}
                                            tick={{ fill: "#94a3b8", fontSize: 11 }}
                                        />
                                        <Tooltip content={<CurveTooltip xLabel="Human score" />} />
                                        <Area
                                            type="monotone"
                                            dataKey="densityPct"
                                            stroke="#4f6fa8"
                                            strokeWidth={2}
                                            fill="#4f6fa8"
                                            fillOpacity={0.18}
                                            isAnimationActive={false}
                                        />
                                    </AreaChart>
                                </ResponsiveContainer>
                            </div>
                        </div>
                    )}
                </div>
            )}

            {kinematicDistributions && (
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                        <div>
                            <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                Cursor movement patterns
                                <InfoTooltip
                                    title="Cursor movement patterns"
                                    text="Compares cursor trajectories against human motor-control physics (Fitts' Law). Real mouse and touchpad movements naturally land in the green zones; scripts and macros cluster in the amber zones."
                                />
                            </span>
                            <p className="mt-0.5 text-xs text-slate-400">
                                Green = natural human movement · Amber = automated or unusual
                            </p>
                        </div>
                        <span className="rounded-lg bg-slate-100 px-2 py-1 text-[11px] font-medium text-slate-600">
                            {kinematicDistributions.total_samples} input samples
                        </span>
                    </div>

                    <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                        <KinematicHistogramCard
                            title="Speed curve balance"
                            subtitle="Normal: 0.15–0.46"
                            helpText="Where peak cursor speed happens during a movement (t_peak / MT). Humans accelerate fast and slow down to aim (peak before halfway, 0.15–0.46). Scripts and Bézier curves usually peak symmetrically near 0.50."
                            bins={kinematicDistributions.asymmetry_bins}
                        />
                        <KinematicHistogramCard
                            title="Pointing speed"
                            subtitle="Normal: 1.5–25.0 bps"
                            helpText="How fast the cursor covers distance relative to target size (Fitts' throughput in bits/s). Values above 25 bps suggest unnatural jumps or scripted cursor teleports."
                            bins={kinematicDistributions.throughput_bins}
                        />
                        <KinematicHistogramCard
                            title="Path straightness"
                            subtitle="Normal: 1.005–1.25"
                            helpText="Actual cursor path length divided by straight-line distance (L / A). Even fast touchpad swipes have tiny natural curvature (> 1.005); linear bots trace exact 1.000 lines."
                            bins={kinematicDistributions.straightness_bins}
                        />
                        <KinematicHistogramCard
                            title="Pause before click"
                            subtitle="Normal: ≥ 5 ms"
                            helpText="Brief pause between stopping the cursor and clicking. Humans normally take a moment (≥ 5 ms) to visually confirm the target; auto-clickers often click immediately (0 ms) on arrival."
                            bins={kinematicDistributions.hover_ms_bins}
                        />
                    </div>
                </div>
            )}
        </div>
    );
}

export function ProjectTaskCharts({ report }: AnalyticsChartsProps) {
    const [selectedProjectName, setSelectedProjectName] = useState<string>("");
    const [selectedTaskName, setSelectedTaskName] = useState<string>("");
    const [projectThresholdPct, setProjectThresholdPct] = useState<number>(30);
    const [taskThresholdPct, setTaskThresholdPct] = useState<number>(25);

    const activeProject = useMemo(() => {
        if (report.project_distributions.length === 0) return null;
        return (
            report.project_distributions.find((p) => p.project === selectedProjectName) ??
            report.project_distributions[0]
        );
    }, [report.project_distributions, selectedProjectName]);

    const projectCurveData = useMemo(
        () =>
            activeProject?.share_distribution.map((pt) => ({
                xPct: Math.round(pt.x * 100),
                densityPct: Math.round(pt.density * 100),
                tailPct: Math.round(pt.prob_at_least * 100),
            })) ?? [],
        [activeProject],
    );

    const activeTask = useMemo(() => {
        if (report.task_distributions.length === 0) return null;
        return (
            report.task_distributions.find((t) => t.task === selectedTaskName) ??
            report.task_distributions[0]
        );
    }, [report.task_distributions, selectedTaskName]);

    const taskCurveData = useMemo(
        () =>
            activeTask?.share_distribution.map((pt) => ({
                xPct: Math.round(pt.x * 100),
                densityPct: Math.round(pt.density * 100),
                tailPct: Math.round(pt.prob_at_least * 100),
            })) ?? [],
        [activeTask],
    );

    if (!activeProject && !activeTask) {
        return null;
    }

    return (
        <div className="space-y-5 px-5 pt-5 sm:px-6">

            {activeProject && (
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                        <div>
                            <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                Estimated time on project
                                <InfoTooltip
                                    title="Estimated time on project"
                                    text="Terminals, docs, and generic browser tabs often do not show a project name. We estimate how much of that nearby work belongs to this project based on time proximity."
                                    details="Drag the slider below to check how likely it is that at least X% of active time went to this project."
                                />
                            </span>
                            <p className="mt-0.5 text-xs text-slate-400">
                                Confirmed IDE/repo time plus nearby terminal, docs &amp; browser work
                            </p>
                        </div>

                        <div className="flex flex-wrap gap-1.5">
                            {report.project_distributions.map((proj) => {
                                const selected = proj.project === activeProject.project;
                                return (
                                    <button
                                        key={proj.project}
                                        type="button"
                                        onClick={() => setSelectedProjectName(proj.project)}
                                        className={`rounded-lg border px-2.5 py-1 font-mono text-xs transition ${
                                            selected
                                                ? "border-accent bg-emerald-50 font-semibold text-accent"
                                                : "border-slate-200 bg-white text-slate-600 hover:bg-slate-50"
                                        }`}
                                    >
                                        {proj.project} ({formatPct(proj.expected_share)})
                                    </button>
                                );
                            })}
                        </div>
                    </div>

                    <div className="mt-3 flex flex-wrap gap-2 text-xs">
                        <span className="rounded-lg bg-emerald-50 px-2.5 py-1 font-medium text-emerald-800">
                            Estimated: {formatDetailedDuration(activeProject.expected_duration_ms)} (
                            {formatPct(activeProject.expected_share)})
                        </span>
                        <span className="rounded-lg bg-slate-100 px-2.5 py-1 text-slate-700">
                            Likely range (80%):{" "}
                            {formatDetailedDuration(activeProject.p10_duration_ms)} –{" "}
                            {formatDetailedDuration(activeProject.p90_duration_ms)} (
                            {formatPct(activeProject.p10_share)}–{formatPct(activeProject.p90_share)})
                        </span>
                        <span className="rounded-lg bg-slate-100 px-2.5 py-1 text-slate-600">
                            Directly confirmed:{" "}
                            {formatDetailedDuration(activeProject.direct_duration_ms)}
                        </span>
                        <span className="rounded-lg bg-slate-100 px-2.5 py-1 text-slate-500">
                            ± {formatDetailedDuration(activeProject.std_dev_ms)} uncertainty
                        </span>
                    </div>

                    <div className="mt-3 h-52 w-full">
                        <ResponsiveContainer width="100%" height="100%">
                            <AreaChart
                                data={projectCurveData}
                                margin={{ top: 10, right: 12, left: -18, bottom: 0 }}
                            >
                                <CartesianGrid
                                    vertical={false}
                                    stroke="#e8ece9"
                                    strokeDasharray="3 5"
                                />
                                <XAxis
                                    dataKey="xPct"
                                    axisLine={false}
                                    tickLine={false}
                                    tickFormatter={(v) => `${v}%`}
                                    tick={{ fill: "#64748b", fontSize: 11 }}
                                />
                                <YAxis
                                    domain={[0, 100]}
                                    axisLine={false}
                                    tickLine={false}
                                    tickFormatter={(v) => `${v}%`}
                                    tick={{ fill: "#94a3b8", fontSize: 11 }}
                                />
                                <Tooltip content={<CurveTooltip xLabel="Project share" />} />
                                <ReferenceLine
                                    x={projectThresholdPct}
                                    stroke="#237a63"
                                    strokeDasharray="4 4"
                                    strokeWidth={1.5}
                                />
                                <Area
                                    type="monotone"
                                    dataKey="densityPct"
                                    stroke="#237a63"
                                    strokeWidth={2}
                                    fill="#237a63"
                                    fillOpacity={0.16}
                                    isAnimationActive={false}
                                />
                            </AreaChart>
                        </ResponsiveContainer>
                    </div>

                    <ShareThresholdControl
                        thresholdPct={projectThresholdPct}
                        onChange={setProjectThresholdPct}
                        activeWorkMs={report.active_work_ms}
                        points={activeProject.share_distribution}
                        accentColor="#237a63"
                    />
                </div>
            )}

            {activeTask && (
                <div className="rounded-2xl border border-slate-200/80 bg-white p-4">
                    <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                        <div>
                            <span className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-slate-500">
                                Estimated time per task
                                <InfoTooltip
                                    title="Estimated time per task"
                                    text="Detects specific tasks from ticket/PR IDs (e.g. PROJ-123, #42) and active source filenames in window and tab titles, then attributes adjacent unnamed work (terminals, docs)."
                                    details="Match confidence reflects how explicit the task signal was (ticket IDs score higher than filenames)."
                                />
                            </span>
                            <p className="mt-0.5 text-xs text-slate-400">
                                Grouped by ticket/PR IDs and source files, plus nearby work
                            </p>
                        </div>

                        <div className="flex flex-wrap gap-1.5">
                            {report.task_distributions.map((item) => {
                                const selected = item.task === activeTask.task;
                                const kindTag = item.source_kind === "ticket" ? "ticket" : "file";
                                return (
                                    <button
                                        key={item.task}
                                        type="button"
                                        onClick={() => setSelectedTaskName(item.task)}
                                        className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 font-mono text-xs transition ${
                                            selected
                                                ? "border-[#4f6fa8] bg-slate-100 font-semibold text-[#3b5687]"
                                                : "border-slate-200 bg-white text-slate-600 hover:bg-slate-50"
                                        }`}
                                    >
                                        <span className="rounded bg-slate-200/70 px-1 py-0.5 text-[10px] font-sans uppercase text-slate-600">
                                            {kindTag}
                                        </span>
                                        <span>{item.task}</span>
                                        <span className="opacity-70">
                                            ({formatPct(item.expected_share)})
                                        </span>
                                    </button>
                                );
                            })}
                        </div>
                    </div>

                    <div className="mt-3 flex flex-wrap gap-2 text-xs">
                        <span className="rounded-lg bg-blue-50 px-2.5 py-1 font-medium text-[#3b5687]">
                            Estimated: {formatDetailedDuration(activeTask.expected_duration_ms)} (
                            {formatPct(activeTask.expected_share)})
                        </span>
                        <span className="rounded-lg bg-slate-100 px-2.5 py-1 text-slate-700">
                            Likely range (80%):{" "}
                            {formatDetailedDuration(activeTask.p10_duration_ms)} –{" "}
                            {formatDetailedDuration(activeTask.p90_duration_ms)} (
                            {formatPct(activeTask.p10_share)}–{formatPct(activeTask.p90_share)})
                        </span>
                        <span className="rounded-lg bg-slate-100 px-2.5 py-1 text-slate-600">
                            Directly confirmed:{" "}
                            {formatDetailedDuration(activeTask.direct_duration_ms)}
                        </span>
                        <span className="rounded-lg bg-emerald-50 px-2.5 py-1 font-medium text-emerald-800">
                            Match confidence: {formatPct(activeTask.task_confidence)}
                        </span>
                        {activeTask.project && (
                            <span className="rounded-lg bg-slate-100 px-2.5 py-1 font-mono text-slate-600">
                                Project: {activeTask.project}
                            </span>
                        )}
                    </div>

                    <div className="mt-3 h-52 w-full">
                        <ResponsiveContainer width="100%" height="100%">
                            <AreaChart
                                data={taskCurveData}
                                margin={{ top: 10, right: 12, left: -18, bottom: 0 }}
                            >
                                <CartesianGrid
                                    vertical={false}
                                    stroke="#e8ece9"
                                    strokeDasharray="3 5"
                                />
                                <XAxis
                                    dataKey="xPct"
                                    axisLine={false}
                                    tickLine={false}
                                    tickFormatter={(v) => `${v}%`}
                                    tick={{ fill: "#64748b", fontSize: 11 }}
                                />
                                <YAxis
                                    domain={[0, 100]}
                                    axisLine={false}
                                    tickLine={false}
                                    tickFormatter={(v) => `${v}%`}
                                    tick={{ fill: "#94a3b8", fontSize: 11 }}
                                />
                                <Tooltip content={<CurveTooltip xLabel="Task share" />} />
                                <ReferenceLine
                                    x={taskThresholdPct}
                                    stroke="#4f6fa8"
                                    strokeDasharray="4 4"
                                    strokeWidth={1.5}
                                />
                                <Area
                                    type="monotone"
                                    dataKey="densityPct"
                                    stroke="#4f6fa8"
                                    strokeWidth={2}
                                    fill="#4f6fa8"
                                    fillOpacity={0.16}
                                    isAnimationActive={false}
                                />
                            </AreaChart>
                        </ResponsiveContainer>
                    </div>

                    <ShareThresholdControl
                        thresholdPct={taskThresholdPct}
                        onChange={setTaskThresholdPct}
                        activeWorkMs={report.active_work_ms}
                        points={activeTask.share_distribution}
                        accentColor="#4f6fa8"
                    />
                </div>
            )}
        </div>
    );
}

export function AnalyticsCharts({ report }: AnalyticsChartsProps) {
    return (
        <>
            <AuthenticityCharts
                confidenceTimeline={report.confidence_timeline}
                humanConfidenceDistribution={report.human_confidence_distribution}
                kinematicDistributions={report.kinematic_distributions}
            />
            <ProjectTaskCharts report={report} />
        </>
    );
}
