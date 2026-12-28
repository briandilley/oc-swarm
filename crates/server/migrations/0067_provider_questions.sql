-- Who was sent to the sign-in provider and isn't back yet. Only that browser has the token, only
-- the provider's answer has the state, and an answer counts once and for this purpose.
CREATE TABLE provider_questions (
    token_hash bytea PRIMARY KEY,
    state_hash bytea NOT NULL,
    provider_id uuid NOT NULL REFERENCES sign_in_provider ON DELETE CASCADE,
    purpose text NOT NULL,
    nonce_hash bytea NOT NULL,
    -- Encrypted. Only whoever has it can use the provider's code.
    verifier bytea NOT NULL,
    -- Where the provider was then, so that the answer goes to no other place.
    places jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

-- Whose account came back, until that person says that it's theirs. Someone else may still have
-- been signed in at the provider.
CREATE TABLE found_accounts (
    token_hash bytea PRIMARY KEY,
    provider_id uuid NOT NULL REFERENCES sign_in_provider ON DELETE CASCADE,
    purpose text NOT NULL,
    subject text NOT NULL,
    name text,
    expires_at timestamptz NOT NULL
);

-- Why someone couldn't come through it last, in our words, for administrators.
ALTER TABLE sign_in_provider ADD COLUMN last_problem text, ADD COLUMN last_problem_at timestamptz;
