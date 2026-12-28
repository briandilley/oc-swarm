-- Sandboxes in accounts directly on a host, without a container or virtual machine. An
-- administrator turns that on for each host.
ALTER TABLE hosts
    ADD COLUMN direct boolean NOT NULL DEFAULT false,
    -- Whether they accepted that the swarm's own server may be on the same computer.
    ADD COLUMN direct_beside_server boolean NOT NULL DEFAULT false,
    -- Whether the server surely is on the same computer, since the worker connected last. If not,
    -- nobody knows.
    ADD COLUMN beside_server boolean NOT NULL DEFAULT false,
    ADD CHECK (direct OR NOT direct_beside_server);

-- 'direct' is new: an administrator turned that off again, or the server did.
ALTER TABLE sandboxes
    DROP CONSTRAINT sandboxes_stopped_because_check,
    ADD CONSTRAINT sandboxes_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restored', 'direct'));
ALTER TABLE sessions
    DROP CONSTRAINT sessions_stopped_because_check,
    ADD CONSTRAINT sessions_stopped_because_check CHECK (
        stopped_because IN ('access', 'revoked', 'outage', 'restart', 'restored', 'waited',
            'memory', 'owner', 'sandbox', 'unanswered', 'silent', 'plan',
            'connection', 'command', 'direct'));
