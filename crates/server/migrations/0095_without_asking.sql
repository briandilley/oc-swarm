-- Agents that work without asking. The server then answers their questions instead of their owners.
ALTER TABLE sessions
    ADD COLUMN without_asking boolean NOT NULL DEFAULT false,
    -- How much the commands of its subagents take that ran like that, as far as they were kept in full.
    ADD COLUMN unasked_bytes bigint NOT NULL DEFAULT 0,
    -- Why it asks, if its owner didn't choose that.
    ADD COLUMN asks_because text CHECK (asks_because IN ('administrator', 'unread')),
    ADD CONSTRAINT asks_or_not CHECK (NOT without_asking OR asks_because IS NULL);

-- Whether people can choose this for their sessions there.
ALTER TABLE machines ADD COLUMN may_work_without_asking boolean NOT NULL DEFAULT true;

ALTER TABLE session_questions
    -- Whether the owner ever saw it. If not, the server answered at once, and the conversation has an
    -- entry of another type for it.
    ADD COLUMN shown boolean NOT NULL DEFAULT true,
    -- Whether it was open when they chose that, which answered it.
    ADD COLUMN by_setting boolean NOT NULL DEFAULT false;

-- What people have read about that, once for all of their sessions. Each part has a version, which rises when
-- it says something else.
CREATE TABLE read_warnings (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    part text NOT NULL,
    version integer NOT NULL,
    PRIMARY KEY (user_id, part)
);
