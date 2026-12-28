-- What the server still needs from an agent daemon that is older than a restore. First which
-- sessions it has, because some can be newer than the backup, and then the history that is missing
-- here. NULL once it has both.
ALTER TABLE agents
    ADD COLUMN after_restore text CHECK (after_restore IN ('sessions', 'history')),
    -- Since when nothing but the daemon keeps the server from having it.
    ADD COLUMN missing_since timestamptz NOT NULL DEFAULT now();
UPDATE agents SET after_restore = 'sessions' WHERE outlived_restore;

-- Whether the host's worker brings a daemon that can say this. Hosts say so when they connect.
ALTER TABLE hosts ADD COLUMN tells_sessions boolean NOT NULL DEFAULT false;

-- Those that still have to say something, and can.
CREATE VIEW unheard_agents AS
SELECT a.id FROM agents a JOIN hosts h ON h.id = host_id
WHERE after_restore IS NOT NULL AND tells_sessions;

-- As before, but it has to run for that too. An older one waits until its host is updated.
CREATE OR REPLACE VIEW active_agents AS
SELECT agent_id AS id FROM active_sessions UNION SELECT agent_id FROM deleted_sessions
UNION SELECT agent_id FROM ai_connections JOIN plans USING (id)
WHERE signing_out OR signing_in_until > now()
UNION SELECT id FROM agents WHERE logins_unchecked
UNION SELECT id FROM unheard_agents;
