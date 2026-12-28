-- Devices can share tools of their MCP servers with the agents of their person. What those are
-- stays in the server's memory, and what they were asked and answered isn't kept at all.

-- Whether the person shares anything there, so that the audit log hears of it only once.
ALTER TABLE sign_ins ADD COLUMN shares boolean NOT NULL DEFAULT false;

-- The server asks about shared tools itself, because an agent daemon could skip that.
ALTER TABLE session_questions
    -- The sign-in of the device that shares the tool. Missing if the agent daemon asks.
    ADD COLUMN device uuid,
    -- The MCP server there.
    ADD COLUMN shared uuid,
    -- A hash of its tools, as they were when this was asked.
    ADD COLUMN tools bytea,
    -- Whether the answer came from that device.
    ADD COLUMN on_device boolean NOT NULL DEFAULT false;

-- What people allowed for a whole session. Only counts while the tools are the same.
CREATE TABLE shared_approvals (
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    device uuid NOT NULL REFERENCES sign_ins ON DELETE CASCADE,
    shared uuid NOT NULL,
    tools bytea NOT NULL,
    -- The answer that did this, for the device to compare with those that were given there.
    question text NOT NULL,
    on_device boolean NOT NULL,
    PRIMARY KEY (session_id, device, shared)
);

-- For people to look up what their agents did on their devices. Only they can see it, and
-- only for 30 days. Has names instead of links to what may be gone.
CREATE TABLE shared_calls (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    session_id uuid REFERENCES sessions ON DELETE SET NULL,
    at timestamptz NOT NULL DEFAULT now(),
    device text NOT NULL,
    server text NOT NULL,
    tool text NOT NULL,
    -- What the person said to this call, or 'before' if they had already allowed it for the
    -- session. Missing if they didn't answer.
    answer text CHECK (answer IN ('once', 'session', 'refuse', 'before')),
    outcome text NOT NULL CHECK (
        outcome IN ('asking', 'running', 'done', 'failed', 'refused', 'stopped', 'unknown'))
);
CREATE INDEX ON shared_calls (owner_id, at);
CREATE INDEX ON shared_calls (at);
CREATE INDEX ON shared_calls (session_id);
