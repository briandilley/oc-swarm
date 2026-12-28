-- Personal sandboxes that nobody uses go to sleep. How long that takes, and how long their owners
-- can keep one running without using it, is up to each host.
ALTER TABLE hosts
    ADD COLUMN idle_minutes integer NOT NULL DEFAULT 30 CHECK (idle_minutes BETWEEN 5 AND 10080),
    ADD COLUMN most_awake_hours integer NOT NULL DEFAULT 8 CHECK (most_awake_hours BETWEEN 0 AND 168);

-- One that sleeps is stopped, so its host needs to know nothing else. `asleep_since` stays until
-- it runs again. If someone stopped it, or lost it, there is none.
ALTER TABLE sandboxes
    ADD COLUMN asleep_since timestamptz,
    ADD COLUMN awake_until timestamptz,
    -- When something last went through a port that its owner opened. Counts as use only for a
    -- while, because a page in a forgotten tab may load by itself.
    ADD COLUMN previewed_at timestamptz;

-- The last two are new. A sandbox went to sleep because nobody answered its agent for a day, or
-- because nothing was heard of its agent for a day.
ALTER TABLE sessions
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox', 'unanswered', 'silent'));
