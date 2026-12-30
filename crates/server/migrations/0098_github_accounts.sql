-- People connect GitHub with a short code now, which GitHub's own `gh` gets beside the server. That needs no app of
-- their own, and they can have several accounts. Connections with an app go on until their owner connects again.
ALTER TABLE git_connections
    ADD COLUMN kind text NOT NULL DEFAULT 'app' CHECK (kind IN ('app', 'gh')),
    -- GitHub's number for the account, because its name can change. Missing for apps.
    ADD COLUMN account_id bigint,
    -- Whether the owner said that this is their account. Someone else could have entered the code.
    ADD COLUMN confirmed boolean NOT NULL DEFAULT true,
    -- The one to take if nothing says which.
    ADD COLUMN usual boolean NOT NULL DEFAULT false,
    ALTER COLUMN app DROP NOT NULL,
    ALTER COLUMN server DROP NOT NULL,
    ALTER COLUMN client_id DROP NOT NULL,
    ALTER COLUMN client_secret DROP NOT NULL,
    ADD CHECK (num_nonnulls(app, server, client_id, client_secret) = CASE kind WHEN 'app' THEN 4 ELSE 0 END),
    ADD CHECK (kind = 'app' OR account IS NOT NULL),
    ADD CHECK (NOT usual OR confirmed AND account IS NOT NULL);
ALTER TABLE git_connections ALTER COLUMN kind DROP DEFAULT;
COMMENT ON COLUMN git_connections.renewal_token IS 'What gets the next login. For gh, its whole file';

UPDATE git_connections SET usual = true WHERE account IS NOT NULL;

DROP INDEX git_connections_owner;
CREATE INDEX git_connections_owner ON git_connections (owner_id);
CREATE UNIQUE INDEX git_connections_app ON git_connections (owner_id) WHERE kind = 'app';
CREATE UNIQUE INDEX git_connections_account ON git_connections (owner_id, account_id);
CREATE UNIQUE INDEX git_connections_usual ON git_connections (owner_id) WHERE usual;

ALTER TABLE ended_git_connections
    ADD COLUMN kind text NOT NULL DEFAULT 'app' CHECK (kind IN ('app', 'gh')),
    ALTER COLUMN client_id DROP NOT NULL,
    ALTER COLUMN client_secret DROP NOT NULL,
    ADD CHECK (num_nonnulls(client_id, client_secret) = CASE kind WHEN 'app' THEN 2 ELSE 0 END);
ALTER TABLE ended_git_connections ALTER COLUMN kind DROP DEFAULT;

-- As before, but no sandbox gets an account before its owner said that it is theirs.
CREATE OR REPLACE VIEW git_access AS
SELECT c.id AS connection_id, s.id AS sandbox_id, m.host_id
FROM git_connections c JOIN sandboxes s ON s.owner_id = c.owner_id
    JOIN machines m ON m.id = s.machine_id JOIN hosts h ON h.id = m.host_id
    LEFT JOIN git_choices o ON o.connection_id = c.id AND o.sandbox_id = s.id
WHERE coalesce(o.allowed, s.personal AND c.personal) AND s.wanted <> 'deleted' AND NOT h.revoked
    AND c.confirmed
    AND EXISTS (SELECT 1 FROM runners r
        WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id);
