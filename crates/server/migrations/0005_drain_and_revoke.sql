ALTER TABLE hosts
    ADD COLUMN draining boolean NOT NULL DEFAULT false,
    ADD COLUMN revoked boolean NOT NULL DEFAULT false,
    -- How long work may continue there without contact with the server.
    ADD COLUMN outage_limit_seconds integer NOT NULL DEFAULT 60
        CHECK (outage_limit_seconds BETWEEN 10 AND 86400);

ALTER TABLE machines ADD COLUMN draining boolean NOT NULL DEFAULT false;

-- Keys that once belonged to a host and must never register again.
CREATE TABLE retired_keys (
    public_key bytea PRIMARY KEY,
    retired_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION retire_key() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO retired_keys (public_key) VALUES (OLD.public_key) ON CONFLICT DO NOTHING;
    RETURN NULL;
END $$;

CREATE TRIGGER retire_changed_key AFTER UPDATE OF public_key ON hosts
    FOR EACH ROW WHEN (OLD.public_key IS NOT NULL AND OLD.public_key IS DISTINCT FROM NEW.public_key)
    EXECUTE FUNCTION retire_key();
CREATE TRIGGER retire_removed_key AFTER DELETE ON hosts
    FOR EACH ROW WHEN (OLD.public_key IS NOT NULL) EXECUTE FUNCTION retire_key();
