-- Agents also stop when their owner stops their sandbox, or when it can't start again.
--
-- 'restored', 'waited' and 'memory' belong to migrations with lower numbers that come later. New
-- servers run those first, and existing ones this. Each has to allow all reasons, or the last
-- one would refuse those of the others.
ALTER TABLE sessions
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox'));
