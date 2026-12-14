-- Explicit reference-consumer migration, never executed during discovery/startup.
CREATE TABLE IF NOT EXISTS identity_users (
    id TEXT PRIMARY KEY CHECK (length(id) = 36),
    issuer TEXT NOT NULL CHECK (length(issuer) BETWEEN 1 AND 2048),
    subject TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 255),
    display_name TEXT NOT NULL CHECK (length(display_name) BETWEEN 1 AND 64),
    email TEXT NOT NULL CHECK (length(email) <= 254),
    UNIQUE (issuer, subject)
);
CREATE TABLE IF NOT EXISTS identity_memberships (
    user_id TEXT NOT NULL REFERENCES identity_users(id),
    tenant_id TEXT NOT NULL CHECK (length(tenant_id) BETWEEN 1 AND 128),
    is_default BOOLEAN NOT NULL DEFAULT FALSE,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    permissions TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (user_id, tenant_id),
    CHECK (cardinality(permissions) <= 64)
);
CREATE UNIQUE INDEX IF NOT EXISTS identity_one_default_membership
    ON identity_memberships(user_id) WHERE is_default AND active;
CREATE TABLE IF NOT EXISTS identity_preferences (
    user_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    theme TEXT NOT NULL CHECK (theme IN ('system', 'light', 'dark')),
    locale TEXT NOT NULL CHECK (locale IN ('en', 'tr')),
    email_notifications BOOLEAN NOT NULL,
    PRIMARY KEY (user_id, tenant_id),
    FOREIGN KEY (user_id, tenant_id) REFERENCES identity_memberships(user_id, tenant_id)
);
