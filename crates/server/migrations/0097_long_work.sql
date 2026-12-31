-- How long agents have worked since their owners did something, so that the server can tell people about
-- those that go on for hours. See `long_work.rs`. This is a table of its own, so that counting never holds
-- up a session.
CREATE TABLE session_work (
    session_id uuid PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
    -- Since the last prompt or answer of its owner.
    seconds integer NOT NULL DEFAULT 0,
    -- What that was when they heard of it last, or 0.
    told integer NOT NULL DEFAULT 0,
    told_at timestamptz
);

INSERT INTO session_work (session_id) SELECT id FROM sessions;

-- After how many hours people want to hear of it. NULL is never.
ALTER TABLE users
    ADD COLUMN long_work_hours integer DEFAULT 4 CHECK (long_work_hours BETWEEN 1 AND 24);

-- Sessions whose agent is at work, as far as the database says. One that waits for its owner, for its
-- machine or at a limit isn't. If it has subagents or commands that it waits for, those count too.
CREATE VIEW sessions_at_work AS
SELECT s.id, s.owner_id, a.host_id
FROM sessions s JOIN agents a ON a.id = s.agent_id JOIN sandboxes b ON b.id = s.sandbox_id
WHERE NOT lost AND NOT stopping AND waits_since IS NULL AND a.reported = 'running'
    AND b.wanted = 'running' AND b.reported = 'running'
    AND (helping
        OR EXISTS (SELECT 1 FROM awaited_commands c WHERE c.session_id = s.id)
        -- After this entry, OpenCode waits until it tries again, such as at the limit of a key.
        OR working AND (SELECT entry->>'type' FROM session_entries e
            WHERE e.session_id = s.id AND source IS NOT NULL
            ORDER BY source DESC LIMIT 1) IS DISTINCT FROM 'retry')
    AND NOT EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL);

-- Phones that still have to hear of it, so that a restart loses none. A phone that hears of several
-- agents at once gets one notification, which leads to this session.
CREATE TABLE phones_to_tell (
    sign_in_id uuid NOT NULL REFERENCES phone_notifications ON DELETE CASCADE,
    session_id uuid NOT NULL REFERENCES session_work ON DELETE CASCADE,
    agents integer NOT NULL,
    hours integer NOT NULL,
    since timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (sign_in_id, session_id)
);

CREATE INDEX phones_to_tell_session ON phones_to_tell (session_id);
