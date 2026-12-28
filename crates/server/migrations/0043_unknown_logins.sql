-- After a restore, a daemon may have logins of plans that are newer than the backup. It has to
-- say once which ones it has, because nobody else could ever end those.
ALTER TABLE agents ADD COLUMN logins_unchecked boolean NOT NULL DEFAULT false;

-- As before, but it has to run for that too.
CREATE OR REPLACE VIEW active_agents AS
SELECT agent_id AS id FROM active_sessions UNION SELECT agent_id FROM deleted_sessions
UNION SELECT agent_id FROM ai_connections JOIN plans USING (id)
WHERE signing_out OR signing_in_until > now()
UNION SELECT id FROM agents WHERE logins_unchecked;
