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

export interface BrowserTabAction {
  source_id: string;
  window_id: number;
  tab_id: number;
  title: string | null;
}

export type UserActionKind =
  | "CollectorStarted"
  | "CollectorStopped"
  | "Heartbeat"
  | { IdleChanged: { idle: boolean } }
  | {
      FocusedApplicationChanged: {
        app_id: string;
        title: string | null;
      };
    }
  | { ActiveBrowserTabChanged: BrowserTabAction }
  | { ActiveBrowserTabTitleChanged: BrowserTabAction }
  | { BrowserWindowFocusChanged: { source_id: string; window_id: number | null; focused: boolean } }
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
