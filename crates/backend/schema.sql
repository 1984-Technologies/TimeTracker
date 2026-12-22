CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL
);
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
