-- Entries only say that OpenCode waits to try again, and not that it did. Until the agent has finished
-- something, only the server's memory knows that it writes. So this now also has those that wait, and says
-- which ones these are. What isn't from the agent doesn't end its pause. See `long_work.rs`.
CREATE OR REPLACE VIEW sessions_at_work AS
SELECT s.id, s.owner_id, a.host_id,
    NOT helping AND NOT EXISTS (SELECT 1 FROM awaited_commands c WHERE c.session_id = s.id)
        AND (SELECT entry->>'type' FROM session_entries e
            WHERE e.session_id = s.id AND source IS NOT NULL
                AND entry->>'type' NOT IN ('title', 'prompt', 'dropped')
            ORDER BY source DESC LIMIT 1) IS NOT DISTINCT FROM 'retry' AS tries_again
FROM sessions s JOIN agents a ON a.id = s.agent_id JOIN sandboxes b ON b.id = s.sandbox_id
WHERE NOT lost AND NOT stopping AND waits_since IS NULL AND a.reported = 'running'
    AND b.wanted = 'running' AND b.reported = 'running'
    AND (working OR helping
        OR EXISTS (SELECT 1 FROM awaited_commands c WHERE c.session_id = s.id))
    AND NOT EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL);
