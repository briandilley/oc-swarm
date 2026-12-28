-- Who stopped the agent of a session while it had something to do, until someone writes to it who
-- may continue it: anyone if NULL, its owner or their local agent if that stopped it, and only its
-- owner if they did.
ALTER TABLE sessions
    ADD COLUMN stopped_by text CHECK (stopped_by IN ('owner', 'agent')),
    -- 'connection' is new: its AI connection was disconnected or signed out.
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox', 'unanswered', 'silent', 'plan', 'connection'));

-- The task whose agent wrote this to another agent of its plan. NULL if a person or their local
-- agent did. Its title, because the task may be gone by the time that someone reads this.
ALTER TABLE session_prompts ADD COLUMN sender text;
