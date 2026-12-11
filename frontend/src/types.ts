export interface UserSummary {
  id: string;
  name: string;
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

export interface AnalyticsReport {
    input_samples?: InputSample[];
    intervals: ActivityInterval[];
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
    overall_human_confidence: number;
    verdicts: DetectorVerdict[];
}
