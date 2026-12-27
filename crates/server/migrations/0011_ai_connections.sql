-- Something encrypted with this server's key, to recognize a wrong key at startup.
ALTER TABLE installation ADD COLUMN vault_check bytea;

-- People's own ways to use AI services. Nobody else may learn that they exist, so
-- changes aren't in the audit log.
CREATE TABLE ai_connections (
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL,
    provider text NOT NULL CHECK (provider IN ('anthropic', 'openai', 'openrouter', 'compatible')),
    -- Only for other services that work like OpenAI's.
    address text CHECK ((address IS NOT NULL) = (provider = 'compatible')),
    -- Encrypted. The key is outside the database.
    api_key bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name));
