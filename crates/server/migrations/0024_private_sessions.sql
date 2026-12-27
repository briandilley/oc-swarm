-- As before, but a session without an AI connection also has its agent daemon for a while
-- after someone looked at it, because comparing its files needs one. The server gives a
-- daemon only the keys of connections that sessions use, so it gets none for this.
CREATE OR REPLACE VIEW active_sessions AS
SELECT s.id, agent_id, ai_connection_id, model
FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
    OR clone IS DISTINCT FROM 'failed'
        AND EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
        AND wanted <> 'deleted'
        AND (working OR helping OR behind OR active_at > now() - interval '15 minutes'
            OR wanted = 'running'
                AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                    OR EXISTS (SELECT 1 FROM session_questions q WHERE q.session_id = s.id))));

-- Only a session's owner may know that it exists, but administrators could tell from the audit
-- log. Its entries about sandboxes have no names any more, or those of sessions would stand
-- out. Deleting a session also deleted its sandbox, so that is what stays of such entries.
UPDATE audit_events SET subject = NULL WHERE action IN ('sandbox.created', 'sandbox.deleted');
UPDATE audit_events SET action = 'sandbox.deleted', subject = NULL WHERE action = 'session.deleted';
