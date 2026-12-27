-- Why the swarm stopped a sandbox itself. NULL if its owner did, or while it is
-- wanted running. Only its owner can start it again.
ALTER TABLE sandboxes
    ADD COLUMN stopped_because text CHECK (stopped_because IN ('access', 'revoked', 'outage'));
