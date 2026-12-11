-- Explicitly reviewed migration; never run by resource startup or discovery.
-- Use a trusted, fixed search_path configured on the application's native pool.
CREATE TABLE IF NOT EXISTS apikit_outbox_namespaces_v1 (
    namespace TEXT PRIMARY KEY CHECK (length(namespace) BETWEEN 1 AND 128),
    scope_id TEXT NOT NULL CHECK (length(scope_id) = 36),
    max_records BIGINT NOT NULL CHECK (max_records BETWEEN 1 AND 1000000),
    retained_records BIGINT NOT NULL DEFAULT 0 CHECK (retained_records >= 0 AND retained_records <= max_records),
    UNIQUE (namespace, scope_id)
);

CREATE TABLE IF NOT EXISTS apikit_outbox_records_v1 (
    namespace TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    destination TEXT NOT NULL CHECK (length(destination) BETWEEN 1 AND 128),
    event_id TEXT NOT NULL CHECK (length(event_id) = 36),
    format_version INTEGER NOT NULL CHECK (format_version = 1),
    envelope TEXT NOT NULL CHECK (octet_length(envelope) BETWEEN 1 AND 1048576),
    max_attempts BIGINT NOT NULL CHECK (max_attempts BETWEEN 1 AND 1000),
    retry_delay_ms BIGINT NOT NULL CHECK (retry_delay_ms BETWEEN 1 AND 86400000),
    retry_unknown BOOLEAN NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'leased', 'retry', 'delivered', 'dead', 'unknown')),
    attempts BIGINT NOT NULL DEFAULT 0 CHECK (attempts >= 0 AND attempts <= max_attempts),
    fencing_token BIGINT NOT NULL DEFAULT 0 CHECK (fencing_token >= 0),
    lease_until_ms BIGINT,
    next_attempt_ms BIGINT,
    last_outcome TEXT CHECK (last_outcome IN ('acknowledged', 'retryable', 'rejected', 'unknown')),
    acknowledgement TEXT CHECK (acknowledgement IN ('handler_completed', 'remote_acknowledged', 'durably_accepted')),
    had_unknown BOOLEAN NOT NULL DEFAULT FALSE,
    created_at_ms BIGINT NOT NULL,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (namespace, destination, event_id),
    FOREIGN KEY (namespace, scope_id) REFERENCES apikit_outbox_namespaces_v1(namespace, scope_id),
    CHECK ((state = 'leased') = (lease_until_ms IS NOT NULL)),
    CHECK ((state IN ('pending', 'retry')) = (next_attempt_ms IS NOT NULL)),
    CHECK ((state = 'delivered') = (acknowledgement IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS apikit_outbox_ready_v1
    ON apikit_outbox_records_v1(namespace, destination, next_attempt_ms, created_at_ms)
    WHERE state IN ('pending', 'retry');
CREATE INDEX IF NOT EXISTS apikit_outbox_expired_v1
    ON apikit_outbox_records_v1(namespace, destination, lease_until_ms)
    WHERE state = 'leased';
CREATE INDEX IF NOT EXISTS apikit_outbox_status_v1
    ON apikit_outbox_records_v1(namespace, updated_at_ms, destination, event_id);
