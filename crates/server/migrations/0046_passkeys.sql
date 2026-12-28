-- What people can sign in with instead of a password. The private half stays on their device.
CREATE TABLE passkeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL,
    -- What the server was called when it was added. Browsers only offer it there.
    server_name text NOT NULL,
    -- What the browser knows it by.
    credential_id bytea NOT NULL UNIQUE,
    -- Its public key and how often it was used, in the form of the library that checks it.
    credential jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz
);

CREATE INDEX passkeys_user ON passkeys (user_id);

-- What the server asked a browser to sign with a passkey, until it answers once. Only that
-- browser has the token, and it counts only for what it was asked for.
CREATE TABLE passkey_questions (
    token_hash bytea PRIMARY KEY,
    purpose text NOT NULL,
    state jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

-- When someone last proved in this browser who they are.
ALTER TABLE sign_ins ADD COLUMN confirmed_at timestamptz NOT NULL DEFAULT now();
UPDATE sign_ins SET confirmed_at = created_at;

-- The name that new passkeys belong to, as of the last start. NULL if none work there.
ALTER TABLE installation ADD COLUMN passkey_name text;

-- Everyone who has a way to sign in at the address that the server has now.
CREATE VIEW able_to_sign_in AS
SELECT id FROM users u WHERE password_hash IS NOT NULL OR EXISTS (
    SELECT 1 FROM passkeys p JOIN installation i ON p.server_name = i.passkey_name
    WHERE p.user_id = u.id);
