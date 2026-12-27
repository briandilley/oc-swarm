-- Sandboxes and agent daemons that are gone from here. Hosts delete only these. Being unknown
-- isn't enough for that, because restoring a backup also forgets what is newer than it.
CREATE TABLE removed_sandboxes (
    id uuid PRIMARY KEY,
    removed_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION remember_removed_sandbox() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO removed_sandboxes (id) VALUES (OLD.id) ON CONFLICT DO NOTHING;
    RETURN NULL;
END $$;

CREATE TRIGGER sandbox_removed AFTER DELETE ON sandboxes
    FOR EACH ROW EXECUTE FUNCTION remember_removed_sandbox();
CREATE TRIGGER agent_removed AFTER DELETE ON agents
    FOR EACH ROW EXECUTE FUNCTION remember_removed_sandbox();

-- It is older than a restored backup, so it may have sessions that nobody here knows. It then
-- stays without any that we do know, until its host or its owner is removed.
ALTER TABLE agents ADD COLUMN outlived_restore boolean NOT NULL DEFAULT false;
