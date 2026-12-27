-- Sessions that their owners deleted, but whose agent daemons still have their part. Each
-- goes once its daemon has deleted that, or along with the whole daemon.
CREATE TABLE deleted_sessions (
    id uuid PRIMARY KEY,
    agent_id uuid NOT NULL REFERENCES agents ON DELETE CASCADE,
    -- What the daemon knows its sandbox by. Missing if that was deleted before.
    sandbox_id uuid
);

CREATE INDEX deleted_sessions_agent ON deleted_sessions (agent_id);

-- The agent daemons that have to run. Deleting needs one too, but none of its keys.
CREATE VIEW active_agents AS
SELECT agent_id AS id FROM active_sessions UNION SELECT agent_id FROM deleted_sessions;
