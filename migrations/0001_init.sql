CREATE TABLE users (username TEXT PRIMARY KEY, password_hash TEXT NOT NULL);
CREATE TABLE sources (name TEXT PRIMARY KEY, key_hash TEXT NOT NULL UNIQUE);

CREATE TABLE alarms (
    id BIGSERIAL PRIMARY KEY,
    source TEXT NOT NULL,
    ref TEXT NOT NULL,
    status TEXT NOT NULL,
    message TEXT NOT NULL,
    -- Whatever else the source sent along.
    details JSONB NOT NULL,
    opened_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    critical_since TIMESTAMPTZ,
    closed_at TIMESTAMPTZ,
    acked_by TEXT,
    ticket TEXT,
    ticket_sent_at TIMESTAMPTZ,
    -- "open", "worse" or "cleared" while that mail is waiting to be sent.
    mail_due TEXT,
    mailed_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX alarms_open ON alarms (source, ref) WHERE closed_at IS NULL;

CREATE TABLE history (
    id BIGSERIAL PRIMARY KEY,
    time TIMESTAMPTZ NOT NULL DEFAULT now(),
    source TEXT NOT NULL,
    ref TEXT NOT NULL,
    status TEXT NOT NULL,
    message TEXT NOT NULL
);
