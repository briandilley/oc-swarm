-- Plans for several agents, which people approve as a whole. A local agent proposes one, and the
-- server starts what it has here once its owner approved that. People see "Plan for 2 agents". In
-- the code they are delegations, because `plans` are those of AI services.
CREATE TABLE delegations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- The conversation in OpenCode that it came from. Only the device knows what that is.
    chat text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- The number of the newest version, and of the one that its owner approved.
    newest integer NOT NULL DEFAULT 1,
    approved integer,
    -- What they approved along with it.
    hours integer CHECK (hours BETWEEN 1 AND 24),
    messages integer CHECK (messages BETWEEN 0 AND 200),
    approved_at timestamptz,
    ends_at timestamptz,
    messages_sent integer NOT NULL DEFAULT 0,
    ended_at timestamptz,
    ended_because text CHECK (
        ended_because IN ('refused', 'expired', 'owner', 'agent', 'time', 'restored')),
    CHECK (num_nonnulls(approved, hours, messages, approved_at, ends_at) IN (0, 5)),
    CHECK ((ended_at IS NULL) = (ended_because IS NULL))
);

CREATE INDEX delegations_owner ON delegations (owner_id, created_at);
CREATE INDEX delegations_open ON delegations (id) WHERE ended_at IS NULL;

-- Nothing in a version or its tasks changes, so what someone read is what they approve.
CREATE TABLE delegation_versions (
    -- Chosen by the device, so that proposing it again adds nothing.
    id uuid PRIMARY KEY,
    delegation_id uuid NOT NULL REFERENCES delegations ON DELETE CASCADE,
    version integer NOT NULL,
    -- What the device called itself.
    device text NOT NULL,
    -- What the local agent suggests. Its owner can choose others.
    hours integer NOT NULL,
    messages integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (delegation_id, version)
);

-- What one agent does. The names stay readable after what they belong to is gone.
CREATE TABLE delegation_tasks (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    version_id uuid NOT NULL REFERENCES delegation_versions ON DELETE CASCADE,
    position integer NOT NULL,
    title text NOT NULL,
    -- The first prompt of its session, exactly like this.
    brief text NOT NULL,
    machine_id uuid REFERENCES machines ON DELETE SET NULL,
    machine_name text NOT NULL,
    -- Both are missing if it gets a new sandbox of its own.
    sandbox_id uuid REFERENCES sandboxes ON DELETE SET NULL,
    sandbox_name text,
    ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    connection_name text NOT NULL,
    model text NOT NULL,
    repository text,
    branch text,
    -- The rest changes once the version is approved. One that failed never starts any more.
    state text NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'started', 'failed')),
    -- Why it still waits, or failed.
    problem text NOT NULL DEFAULT '',
    -- Missing again once its owner deleted that.
    session_id uuid REFERENCES sessions ON DELETE SET NULL,
    UNIQUE (version_id, position)
);

CREATE UNIQUE INDEX delegation_tasks_session ON delegation_tasks (session_id);
CREATE INDEX delegation_tasks_machine ON delegation_tasks (machine_id);
CREATE INDEX delegation_tasks_sandbox ON delegation_tasks (sandbox_id);
CREATE INDEX delegation_tasks_ai_connection ON delegation_tasks (ai_connection_id);

-- The MCP servers on their owner's devices that a task may use. Each still asks first.
CREATE TABLE delegation_tools (
    task_id uuid NOT NULL REFERENCES delegation_tasks ON DELETE CASCADE,
    device uuid NOT NULL,
    shared uuid NOT NULL,
    device_name text NOT NULL,
    name text NOT NULL,
    PRIMARY KEY (task_id, device, shared)
);

-- The tasks of all plans that were approved and haven't ended.
CREATE VIEW running_tasks AS
SELECT t.id, d.id AS delegation_id, owner_id, approved_at, position, machine_id, ai_connection_id, state,
    session_id
FROM delegations d JOIN delegation_versions v ON v.delegation_id = d.id AND v.version = d.approved
    JOIN delegation_tasks t ON t.version_id = v.id
WHERE ended_at IS NULL;

-- 'plan' is new: the plan of the session ended. 'unanswered' and 'silent' belong to a migration
-- with a lower number, see 0044.
ALTER TABLE sessions
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox', 'unanswered', 'silent', 'plan'));
