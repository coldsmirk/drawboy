-- drawboy's schema. Every table is drawboy_-prefixed: the library must not squat generic names in
-- a host's schema. Ids are opaque strings (TEXT); lease tokens never leave the server (UUID).
-- Transcript entries and fold records are stored as `json`, not `jsonb`: byte-for-byte as
-- written, and without jsonb's refusal of the \u0000 escape.

-- One row per conversation: metadata, and the turn lease that keeps one turn per session across
-- replicas — `turn_token` (the running turn's stable fence) and `locked_until` (its self-expiring
-- deadline on the database clock; no reaper needed).
CREATE TABLE drawboy_sessions (
    id               TEXT PRIMARY KEY,
    owner            TEXT NOT NULL,
    title            TEXT NOT NULL,
    length           INTEGER NOT NULL DEFAULT 0 CHECK (length >= 0),
    occupancy        BIGINT,
    -- Whether `occupancy` is drawboy's estimate rather than the provider's report.
    occupancy_estimated BOOLEAN NOT NULL DEFAULT false,
    active_groups    TEXT[] NOT NULL DEFAULT '{}',
    turn_token       UUID,
    locked_until     TIMESTAMPTZ,
    turn_message_id  TEXT,
    cancel_requested BOOLEAN NOT NULL DEFAULT false,
    last_message_id  TEXT,
    last_turn_token  UUID,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- An owner's sessions, most recently active first (the list and its cursor).
CREATE INDEX drawboy_sessions_owner_activity
    ON drawboy_sessions (owner, updated_at DESC, id DESC);

-- The transcript: one row per entry, positions 0.. per session.
CREATE TABLE drawboy_entries (
    session_id TEXT NOT NULL REFERENCES drawboy_sessions (id) ON DELETE CASCADE,
    position   INTEGER NOT NULL CHECK (position >= 0),
    format     SMALLINT NOT NULL,
    body       JSON NOT NULL,
    PRIMARY KEY (session_id, position)
);

-- The fold log: append-only, in order. `at` places a fold's seam, `upto` is its watermark.
CREATE TABLE drawboy_folds (
    session_id TEXT NOT NULL REFERENCES drawboy_sessions (id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    at         INTEGER NOT NULL,
    upto       INTEGER NOT NULL,
    format     SMALLINT NOT NULL,
    body       JSON NOT NULL,
    PRIMARY KEY (session_id, seq)
);

-- One row per configured provider; the key is stored as entered and never returned by the API.
-- Empty `model`/`base_url` mean the provider's default. `settings` holds the operator's model
-- settings and the provider's reported facts.
CREATE TABLE drawboy_providers (
    provider   TEXT PRIMARY KEY,
    api_key    TEXT NOT NULL DEFAULT '',
    model      TEXT NOT NULL DEFAULT '',
    base_url   TEXT NOT NULL DEFAULT '',
    settings   JSON NOT NULL DEFAULT '{}',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The assistant's scalar state, one value per key: `assistant_state`, `memory_policy`.
CREATE TABLE drawboy_settings (
    key        TEXT PRIMARY KEY,
    value      JSON NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Durable memory. A platform entry carries no scope key; a scoped entry names one.
CREATE TABLE drawboy_memories (
    id             TEXT PRIMARY KEY,
    scope          TEXT NOT NULL CHECK (scope IN ('platform', 'scoped')),
    scope_key      TEXT,
    kind           TEXT NOT NULL CHECK (kind IN ('fact', 'preference', 'lesson')),
    content        TEXT NOT NULL,
    source_session TEXT,
    disabled       BOOLEAN NOT NULL DEFAULT false,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT drawboy_memories_scope_agrees CHECK (
        (scope = 'platform' AND scope_key IS NULL) OR (scope = 'scoped' AND scope_key IS NOT NULL)
    )
);

-- Every turn reads the platform bucket plus one scoped bucket.
CREATE INDEX drawboy_memories_bucket ON drawboy_memories (scope, scope_key);

-- Interaction answers on their way to the replica holding the card: taken once by the holder.
CREATE TABLE drawboy_interaction_answers (
    interaction_id TEXT PRIMARY KEY,
    session_id     TEXT NOT NULL,
    answer         JSON NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Token accounting, one row per provider request. No reference to the session: usage outlives
-- a deleted conversation.
CREATE TABLE drawboy_usage (
    id                 BIGSERIAL PRIMARY KEY,
    session_id         TEXT NOT NULL,
    owner              TEXT NOT NULL,
    provider           TEXT NOT NULL,
    model              TEXT NOT NULL,
    purpose            TEXT NOT NULL,
    input_tokens       BIGINT NOT NULL,
    cache_read_tokens  BIGINT NOT NULL,
    cache_write_tokens BIGINT NOT NULL,
    output_tokens      BIGINT NOT NULL,
    reasoning_tokens   BIGINT NOT NULL,
    cost_usd           DOUBLE PRECISION,
    recorded_at        TIMESTAMPTZ NOT NULL
);

CREATE INDEX drawboy_usage_owner_time ON drawboy_usage (owner, recorded_at);
CREATE INDEX drawboy_usage_time ON drawboy_usage (recorded_at);
