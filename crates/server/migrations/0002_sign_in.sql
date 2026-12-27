CREATE TABLE users (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    username text NOT NULL UNIQUE,
    administrator boolean NOT NULL,
    -- An Argon2 hash. NULL until the person has chosen a password.
    password_hash text,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Links and sessions store only a hash of their token, so reading the database
-- is not enough to use one.
CREATE TABLE setup_links (
    token_hash bytea PRIMARY KEY,
    expires_at timestamptz NOT NULL
);

CREATE TABLE sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    token_hash bytea NOT NULL UNIQUE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    user_agent text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX sessions_user ON sessions (user_id);

-- Counts recent attempts for each username, whether or not it exists.
CREATE TABLE sign_in_attempts (
    username text PRIMARY KEY,
    attempts integer NOT NULL,
    last_at timestamptz NOT NULL,
    retry_at timestamptz NOT NULL
);

-- Names are copied, so entries stay readable after a user is removed.
CREATE TABLE audit_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at timestamptz NOT NULL DEFAULT now(),
    action text NOT NULL,
    -- Who did it. NULL when nobody was signed in.
    actor text,
    -- Whose account it concerns, when known.
    subject text
);
