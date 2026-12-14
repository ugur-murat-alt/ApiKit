-- Infrastructure only. Credentials use the established Fernet format.
CREATE TABLE IF NOT EXISTS identity_admission (
    singleton BOOLEAN PRIMARY KEY CHECK (singleton),
    max_sessions BIGINT NOT NULL CHECK (max_sessions BETWEEN 1 AND 10000),
    max_challenges BIGINT NOT NULL CHECK (max_challenges BETWEEN 1 AND 10000)
);
INSERT INTO identity_admission VALUES (TRUE,10000,10000) ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS identity_login_challenges (
    browser_id TEXT PRIMARY KEY CHECK (length(browser_id) <= 64),
    state_hash BYTEA NOT NULL CHECK (octet_length(state_hash) = 32),
    expires_at BIGINT NOT NULL,
    secrets TEXT NOT NULL CHECK (octet_length(secrets) <= 16384)
);
CREATE INDEX IF NOT EXISTS identity_login_expiry ON identity_login_challenges(expires_at);
CREATE TABLE IF NOT EXISTS identity_sessions (
    id TEXT PRIMARY KEY CHECK (length(id) = 36),
    browser_id TEXT NOT NULL UNIQUE CHECK (length(browser_id) <= 64),
    user_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    revoked_at BIGINT,
    generation BIGINT NOT NULL DEFAULT 0 CHECK (generation >= 0),
    refresh_state TEXT NOT NULL DEFAULT 'ready' CHECK (refresh_state IN ('ready','in_flight','uncertain','revoked')),
    refresh_attempt TEXT,
    refresh_started_at BIGINT,
    credentials TEXT NOT NULL CHECK (octet_length(credentials) <= 131072),
    FOREIGN KEY (user_id,tenant_id) REFERENCES identity_memberships(user_id,tenant_id),
    CHECK ((refresh_state = 'in_flight') = (refresh_started_at IS NOT NULL)),
    CHECK (expires_at > created_at)
);
CREATE INDEX IF NOT EXISTS identity_session_owner ON identity_sessions(user_id,tenant_id,created_at);
CREATE INDEX IF NOT EXISTS identity_session_expiry ON identity_sessions(expires_at);
