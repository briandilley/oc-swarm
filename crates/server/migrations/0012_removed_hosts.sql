-- Hosts that an administrator removed. Their workers delete what is left there. Being
-- unknown isn't enough for that, because restoring a backup also forgets hosts.
CREATE TABLE removed_hosts (
    id uuid PRIMARY KEY,
    removed_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION remember_removed_host() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO removed_hosts (id) VALUES (OLD.id);
    RETURN NULL;
END $$;

CREATE TRIGGER host_removed AFTER DELETE ON hosts
    FOR EACH ROW EXECUTE FUNCTION remember_removed_host();

-- Missing for keys that were retired before this was recorded.
ALTER TABLE retired_keys ADD COLUMN host_id uuid;

CREATE OR REPLACE FUNCTION retire_key() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO retired_keys (public_key, host_id) VALUES (OLD.public_key, OLD.id)
    ON CONFLICT DO NOTHING;
    RETURN NULL;
END $$;
