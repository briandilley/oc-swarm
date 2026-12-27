-- One person's agent daemon on one host. It runs while any of its sessions is active.
CREATE TABLE agents (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    host_id uuid NOT NULL REFERENCES hosts ON DELETE CASCADE,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    backend text NOT NULL,
    cpu_millis integer NOT NULL DEFAULT 1000,
    memory_mb integer NOT NULL DEFAULT 1024,
    -- What the host said last, like for sandboxes.
    reported text CHECK (reported IN ('preparing', 'running', 'stopped', 'failed')),
    problem text NOT NULL DEFAULT '',
    UNIQUE (host_id, owner_id)
);

CREATE INDEX agents_owner ON agents (owner_id);

-- Conversations with agents. They outlive the machine and the sandbox they used.
CREATE TABLE sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    agent_id uuid REFERENCES agents ON DELETE SET NULL,
    machine_id uuid REFERENCES machines ON DELETE SET NULL,
    machine_name text NOT NULL,
    sandbox_id uuid REFERENCES sandboxes ON DELETE SET NULL,
    ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    model text NOT NULL,
    title text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    -- When something last happened.
    active_at timestamptz NOT NULL DEFAULT now(),
    working boolean NOT NULL DEFAULT false,
    -- Its host lost its files, so it can't continue.
    lost boolean NOT NULL DEFAULT false
);

CREATE INDEX sessions_owner ON sessions (owner_id);
CREATE INDEX sessions_agent ON sessions (agent_id);

-- Everything that happened in a session, as its agent daemon numbered it.
CREATE TABLE session_entries (
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    number bigint NOT NULL,
    entry jsonb NOT NULL,
    PRIMARY KEY (session_id, number)
);

-- Prompts that haven't reached the agent yet. They become entries once they have.
CREATE TABLE session_prompts (
    id text PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    text text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX session_prompts_session ON session_prompts (session_id);

-- Those that need their agent daemon to run and to reach their AI service.
CREATE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s JOIN runners r ON r.machine_id = s.machine_id AND r.user_id = s.owner_id
    JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND ai_connection_id IS NOT NULL
    AND (working OR active_at > now() - interval '15 minutes'
        OR wanted = 'running'
            AND EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id));
