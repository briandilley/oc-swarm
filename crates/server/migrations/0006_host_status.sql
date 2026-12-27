ALTER TABLE hosts
    -- Without contact, work there stops by this time. Kept separately because a
    -- host that is offline hasn't heard about a new outage limit.
    ADD COLUMN may_work_until timestamptz,
    -- Which side is too old, if they can't talk to each other.
    ADD COLUMN needs_update text CHECK (needs_update IN ('worker', 'server'));

UPDATE hosts SET
    may_work_until = last_seen_at + make_interval(secs => outage_limit_seconds),
    needs_update = CASE WHEN outdated THEN 'worker' END;

ALTER TABLE hosts DROP COLUMN outdated;

-- Finds a recent identical event, so strangers can't fill the log.
CREATE INDEX audit_events_recent ON audit_events (action, at);
