-- People's own connections to Git hosts. Nobody else may learn that they exist, so changes
-- aren't in the audit log. Everything secret in here is encrypted, and the key is outside the
-- database.
CREATE TABLE git_connections (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    provider text NOT NULL CHECK (provider IN ('github')),
    name text NOT NULL,
    -- The app at the Git host that belongs to the same person, and only serves this connection.
    app text NOT NULL,
    -- The address of this server that the app knows. GitHub sends people back to no other.
    server text NOT NULL,
    client_id text NOT NULL,
    client_secret bytea NOT NULL,
    -- What they are called there. Missing until they have signed in once.
    account text,
    -- The current login, and what gets the next one. Missing if they have to sign in there.
    access_token bytea,
    access_ends_at timestamptz,
    renewal_token bytea,
    renewed_at timestamptz,
    -- Whether all of their personal sandboxes have it, also later ones.
    personal boolean NOT NULL,
    -- For commits in the sandboxes that have it.
    author_name text NOT NULL DEFAULT '',
    author_email text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (num_nonnulls(access_token, access_ends_at, renewal_token, renewed_at) IN (0, 4)),
    CHECK (access_token IS NULL OR account IS NOT NULL)
);

-- One for each person. This is all that has to change in here to allow more.
CREATE UNIQUE INDEX git_connections_owner ON git_connections (owner_id);

-- What someone chose for one sandbox, whatever they chose for all of them.
CREATE TABLE git_choices (
    connection_id uuid NOT NULL REFERENCES git_connections ON DELETE CASCADE,
    sandbox_id uuid NOT NULL REFERENCES sandboxes ON DELETE CASCADE,
    allowed boolean NOT NULL,
    PRIMARY KEY (connection_id, sandbox_id)
);

-- The sandboxes that may use each connection right now.
CREATE VIEW git_access AS
SELECT c.id AS connection_id, s.id AS sandbox_id, m.host_id
FROM git_connections c JOIN sandboxes s ON s.owner_id = c.owner_id
    JOIN machines m ON m.id = s.machine_id JOIN hosts h ON h.id = m.host_id
    LEFT JOIN git_choices o ON o.connection_id = c.id AND o.sandbox_id = s.id
WHERE coalesce(o.allowed, s.personal AND c.personal) AND s.wanted <> 'deleted' AND NOT h.revoked
    AND EXISTS (SELECT 1 FROM runners r
        WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id);

-- The sandboxes that got the current login. Once one of them may not have it any more, the
-- server gets a new login, which ends this one. So a sandbox stays in here after it is gone.
CREATE TABLE git_given (
    connection_id uuid NOT NULL REFERENCES git_connections ON DELETE CASCADE,
    sandbox_id uuid NOT NULL,
    PRIMARY KEY (connection_id, sandbox_id)
);

-- Logins that can only read one repository, each for one clone in a sandbox that has no
-- connection. The server ends them right after it. By themselves they end after 8 hours.
CREATE TABLE git_clone_logins (
    id uuid PRIMARY KEY,
    connection_id uuid NOT NULL REFERENCES git_connections ON DELETE CASCADE,
    access_token bytea NOT NULL,
    ends_at timestamptz NOT NULL DEFAULT now() + interval '8 hours'
);

-- Someone who is at the Git host right now, and will come back with what this expects. Only a
-- hash, like for sign-ins, and only for the browser that it began in.
CREATE TABLE git_steps (
    state_hash bytea PRIMARY KEY,
    sign_in_id uuid NOT NULL REFERENCES sign_ins ON DELETE CASCADE,
    provider text NOT NULL,
    -- For a new connection, which only gets a row once its app exists.
    personal boolean,
    server text,
    -- Otherwise they sign in for this one, and its login only comes to whoever has the verifier.
    connection_id uuid REFERENCES git_connections ON DELETE CASCADE,
    verifier bytea,
    expires_at timestamptz NOT NULL,
    CHECK (num_nonnulls(personal, server) = CASE WHEN connection_id IS NULL THEN 2 ELSE 0 END
        AND (verifier IS NULL) = (connection_id IS NULL))
);

-- Connections that ended here, but maybe not at the Git host yet. Their owner may be gone.
CREATE TABLE ended_git_connections (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL,
    provider text NOT NULL,
    client_id text NOT NULL,
    client_secret bytea NOT NULL,
    access_token bytea NOT NULL,
    access_ends_at timestamptz NOT NULL,
    renewal_token bytea NOT NULL,
    ended_at timestamptz NOT NULL DEFAULT now(),
    try_at timestamptz NOT NULL DEFAULT now()
);
