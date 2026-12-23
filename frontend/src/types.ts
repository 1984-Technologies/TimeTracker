export interface UserSummary {
  id: string;
  name: string;
  role?: string | null;
}

export interface TeamMemberOverview {
  id: string;
  name: string;
  role: string | null;
  is_online: boolean;
  total_tracked_ms: number;
  active_work_ms: number;
  idle_time_ms: number;
  deep_work_ms: number;
  communication_ms: number;
  distraction_ms: number;
  uncategorized_ms: number;
  context_switches: number;
  median_focus_streak_ms: number;
  longest_deep_work_streak_ms: number;
  overall_human_confidence: number | null;
  daily_work_ms: number[];
}

export interface RoleBenchmark {
  role: string;
  member_count: number;
  active_member_count: number;
  total_active_work_ms: number;
  total_deep_work_ms: number;
  total_communication_ms: number;
  total_distraction_ms: number;
  total_uncategorized_ms: number;
  median_active_work_ms: number;
  median_deep_work_ms: number;
  median_deep_work_share: number;
  median_focus_streak_ms: number;
  median_switches_per_hour: number | null;
  flagged_count: number;
}

export interface TeamSummaryMetrics {
  total_members: number;
  active_members: number;
  online_members: number;
  flagged_members: number;
  total_tracked_ms: number;
  total_active_work_ms: number;
  total_idle_time_ms: number;
  total_deep_work_ms: number;
  total_communication_ms: number;
  total_distraction_ms: number;
  total_uncategorized_ms: number;
  median_active_work_ms: number;
  median_deep_work_share: number;
  median_focus_streak_ms: number;
  median_switches_per_hour: number | null;
}

export interface TeamOverviewReport {
  start: string;
  end: string;
  members: TeamMemberOverview[];
  roles: RoleBenchmark[];
  team_median: RoleBenchmark | null;
  summary: TeamSummaryMetrics;
}

export interface UserRoleBenchmark {
  role: string | null;
  benchmark: RoleBenchmark | null;
}

export type ObservationType =
  | "Idle"
  | "FocusedApplication"
  | "Keyboard"
  | "MouseClick"
  | "MouseMove"
  | "BrowserActivity"
  | "MouseKeyboardActivity";

export type AdapterStatus =
  | "Available"
  | { Unavailable: { reason: string } };

export type UserActionKind =
  | "CollectorStarted"
  | "CollectorStopped"
  | "Heartbeat"
  | { SensorHeartbeat: { observation_type: ObservationType } }
  | { IdleChanged: { idle: boolean } }
  | {
      FocusedApplicationChanged: {
        app_id: string;
        title: string | null;
      };
    }
  | {
      AdapterStatus: {
        adapter_id: string;
        observation_type: ObservationType;
        status: AdapterStatus;
      };
    };

export interface UserAction {
  id: string;
  device_id: string;
  occurred_at: string;
  kind: UserActionKind;
}

export interface AnomalyFlag {
    start: string;
    end: string;
    code: string;
    description: string;
}

export interface DetectorVerdict {
    detector: string;
    human_confidence: number;
    flags: AnomalyFlag[];
}

export interface ProjectBreakdown {
    project: string;
    duration_ms: number;
}

export type ClassifierMode = "embeddings" | "rules";

export type ActivityLabel = "deep_work" | "communication" | "distraction" | "uncategorized" | "idle";

export type TabLabel = Exclude<ActivityLabel, "idle">;
export interface TabObservation {
  device_id: string;
  event_id: string;
}

export interface ActivityInterval {
  start: string;
  end: string;
  app: string | null;
  project: string | null;
  label: ActivityLabel;
  is_idle?: boolean;
  rule_label?: ActivityLabel;
  embedding_label?: TabLabel | null;
  tab_observation?: TabObservation;
  tab_title?: string;
  tab_domain?: string;
  corrected_label?: TabLabel;
  app_rule_label?: TabLabel;
}

export interface InputSample {
  end: string;
  duration_ms: number;
  keys: number;
  clicks: number;
  moves: number;
}

export interface DistributionPoint {
    x: number;
    density: number;
    prob_at_least: number;
}

export interface ProjectTimeDistribution {
    project: string;
    direct_duration_ms: number;
    expected_duration_ms: number;
    std_dev_ms: number;
    p10_duration_ms: number;
    p50_duration_ms: number;
    p90_duration_ms: number;
    expected_share: number;
    p10_share: number;
    p90_share: number;
    share_distribution: DistributionPoint[];
}

export interface TaskTimeDistribution {
    task: string;
    project: string | null;
    source_kind: string;
    direct_duration_ms: number;
    expected_duration_ms: number;
    std_dev_ms: number;
    p10_duration_ms: number;
    p50_duration_ms: number;
    p90_duration_ms: number;
    expected_share: number;
    p10_share: number;
    p90_share: number;
    task_confidence: number;
    share_distribution: DistributionPoint[];
}

export interface ConfidenceTimelinePoint {
    start: string;
    end: string;
    human_probability: number;
    bucket_count: number;
    flag_codes: string[];
}

export interface HumanConfidenceDistribution {
    alpha: number;
    beta: number;
    mean: number;
    p10: number;
    p90: number;
    sample_buckets: number;
    curve: DistributionPoint[];
}

export interface KinematicDistributionBucket {
    label: string;
    count: number;
    is_human_zone: boolean;
}

export interface KinematicDistributions {
    total_samples: number;
    asymmetry_bins: KinematicDistributionBucket[];
    throughput_bins: KinematicDistributionBucket[];
    straightness_bins: KinematicDistributionBucket[];
    hover_ms_bins: KinematicDistributionBucket[];
}

export interface MergedTracks {
    apps: { start: string; end: string; app: string | null; hidden: boolean }[];
    classes: { start: string; end: string; label: ActivityLabel; corrected: boolean }[];
}

export interface AppActivity {
    buckets: { start_ms: number; durations_ms: Record<string, number> }[];
    totals: Record<string, number>;
}

export interface DeviceAnalyticsReport {
    device_id: string;
    total_tracked_ms: number;
    active_work_ms: number;
    idle_time_ms: number;
    deep_work_ms: number;
    communication_ms: number;
    distraction_ms: number;
    uncategorized_ms: number;
    context_switches: number;
    median_focus_streak_ms: number;
    longest_deep_work_streak_ms: number;
    overall_human_confidence: number | null;
    verdicts: DetectorVerdict[];
    raw_intervals: ActivityInterval[];
    intervals: MergedTracks;
    input_samples?: InputSample[];
    confidence_timeline: ConfidenceTimelinePoint[];
    human_confidence_distribution: HumanConfidenceDistribution | null;
    kinematic_distributions: KinematicDistributions | null;
}

export interface AnalyticsReport {
    app_activity: AppActivity;
    input_samples?: InputSample[];
    raw_intervals: ActivityInterval[];
    intervals: MergedTracks;
    total_tracked_ms: number;
    active_work_ms: number;
    idle_time_ms: number;
    deep_work_ms: number;
    communication_ms: number;
    distraction_ms: number;
    uncategorized_ms: number;
    context_switches: number;
    median_focus_streak_ms: number;
    longest_deep_work_streak_ms: number;
    projects: ProjectBreakdown[];
    overall_human_confidence: number | null;
    project_distributions: ProjectTimeDistribution[];
    task_distributions: TaskTimeDistribution[];
    confidence_timeline: ConfidenceTimelinePoint[];
    human_confidence_distribution: HumanConfidenceDistribution | null;
    kinematic_distributions: KinematicDistributions | null;
    verdicts: DetectorVerdict[];
    devices?: DeviceAnalyticsReport[];
}
