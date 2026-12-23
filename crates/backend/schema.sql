CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL
);
ALTER TABLE users ADD COLUMN IF NOT EXISTS role TEXT;
CREATE TABLE IF NOT EXISTS admin_accounts (
    id UUID PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id),
    credential_hash TEXT NOT NULL CHECK (credential_hash ~ '^[0-9a-f]{64}$')
);
CREATE TABLE IF NOT EXISTS events (
    id UUID NOT NULL,
    user_id UUID NOT NULL REFERENCES users(id),
    device_id UUID NOT NULL REFERENCES devices(id),
    occurred_at TIMESTAMPTZ NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    payload JSONB NOT NULL,
    action JSONB,
    PRIMARY KEY (device_id, id)
);
CREATE INDEX IF NOT EXISTS events_user_time ON events(user_id, occurred_at, id);
CREATE INDEX IF NOT EXISTS events_user_device_time ON events(user_id, device_id, occurred_at, id);
CREATE INDEX IF NOT EXISTS events_action_user_time
    ON events (user_id, occurred_at, id) INCLUDE (device_id)
    WHERE action IS NOT NULL;

-- Version 1 of the compact daily-work signal. Keep this function immutable: stored
-- generated values must have the same meaning for old rows and new inserts.
CREATE OR REPLACE FUNCTION timetracker_work_signal_v1(payload JSONB) RETURNS TEXT
LANGUAGE SQL IMMUTABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN payload->'kind' ?| ARRAY['Heartbeat', 'SensorHeartbeat'] THEN 'heartbeat'
        WHEN payload->'kind' ? 'AdapterStatus' THEN 'ignored'
        WHEN payload->'kind' ? 'CollectorStopped'
          OR payload #>> '{kind,Observation,SystemSleepChanged,sleeping}' = 'true' THEN 'stop'
        WHEN payload->'kind' ? 'CollectorStarted'
          OR payload->'kind'->'Observation' ?| ARRAY[
              'SystemSleepChanged', 'FocusedApplicationChanged',
              'ActiveBrowserTabChanged', 'ActiveBrowserTabTitleChanged', 'BrowserWindowFocusChanged'
          ] THEN 'start'
        WHEN payload #>> '{kind,Observation,IdleChanged,idle}' = 'true' THEN 'idle'
        WHEN payload #>> '{kind,Observation,IdleChanged,idle}' = 'false' THEN 'active'
        WHEN payload->'kind'->'Observation' ? 'MouseKeyboardActivitySummary' THEN
            CASE WHEN (payload #>> '{kind,Observation,MouseKeyboardActivitySummary,keypress_count}')::numeric > 0
                   OR (payload #>> '{kind,Observation,MouseKeyboardActivitySummary,mouse_click_count}')::numeric > 0
                   OR (payload #>> '{kind,Observation,MouseKeyboardActivitySummary,mouse_move_count}')::numeric > 0
                   OR COALESCE(payload #> '{kind,Observation,MouseKeyboardActivitySummary,kinematics}', 'null'::jsonb) <> 'null'::jsonb
                 THEN 'input' ELSE 'empty_input' END
        ELSE 'other'
    END
$$;
ALTER TABLE events ADD COLUMN IF NOT EXISTS work_signal TEXT
    GENERATED ALWAYS AS (timetracker_work_signal_v1(payload)) STORED;
CREATE INDEX IF NOT EXISTS events_work_signal_time
    ON events (user_id, occurred_at, id) INCLUDE (device_id, work_signal)
    WHERE work_signal IN ('heartbeat', 'start', 'stop', 'idle', 'active', 'input', 'empty_input');
CREATE INDEX IF NOT EXISTS events_work_state_before
    ON events (user_id, device_id, occurred_at DESC, id DESC) INCLUDE (work_signal)
    WHERE work_signal NOT IN ('heartbeat', 'ignored', 'input', 'empty_input');

CREATE TABLE IF NOT EXISTS tab_corrections (
    user_id UUID NOT NULL REFERENCES users(id),
    device_id UUID NOT NULL,
    event_id UUID NOT NULL,
    label TEXT NOT NULL CHECK (label IN ('deep_work', 'communication', 'distraction', 'uncategorized')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (user_id, device_id, event_id),
    FOREIGN KEY (device_id, event_id) REFERENCES events(device_id, id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS activity_app_rules (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    app_id TEXT NOT NULL,
    label TEXT NOT NULL CHECK (label IN ('deep_work', 'communication', 'distraction', 'uncategorized')),
    PRIMARY KEY (user_id, app_id)
);
