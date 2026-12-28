-- The one service where people can sign in instead of here, such as Authentik.
CREATE TABLE sign_in_provider (
    id uuid PRIMARY KEY,
    -- There is at most one.
    only_row boolean NOT NULL UNIQUE DEFAULT true CHECK (only_row),
    name text NOT NULL,
    -- Its address, exactly as it says it. Another one is another provider.
    issuer text NOT NULL,
    client_id text NOT NULL,
    -- Encrypted. NULL after the encryption key was replaced, until someone enters it again.
    client_secret bytea,
    -- What an administrator trusts for it, beyond what everyone does.
    certificates bytea[] NOT NULL,
    -- Where it had to send people back to when someone last saved this. The provider only
    -- allows what it was told, so this shows that the server's address has changed since.
    returns_to text NOT NULL
);

-- Which account there belongs to whom here. Nothing else that the provider says finds a person.
CREATE TABLE linked_accounts (
    provider_id uuid NOT NULL REFERENCES sign_in_provider ON DELETE CASCADE,
    -- What the provider calls it, forever and for nobody else.
    subject text NOT NULL,
    user_id uuid NOT NULL UNIQUE REFERENCES users ON DELETE CASCADE,
    -- Its name when it was linked, only to show.
    name text,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (provider_id, subject)
);

-- Which provider someone came through, if any.
ALTER TABLE sign_ins ADD COLUMN provider_id uuid REFERENCES sign_in_provider ON DELETE CASCADE;

-- Who can sign in at the server's address by themselves, whatever happens to the provider.
CREATE VIEW able_without_provider AS
SELECT id FROM users u WHERE password_hash IS NOT NULL OR EXISTS (
    SELECT 1 FROM passkeys p JOIN installation i ON p.server_name = i.passkey_name
    WHERE p.user_id = u.id);

-- Nobody can come through the provider while its client secret is missing.
CREATE OR REPLACE VIEW able_to_sign_in AS
SELECT id FROM able_without_provider
UNION
SELECT user_id FROM linked_accounts JOIN sign_in_provider p ON p.id = provider_id
WHERE client_secret IS NOT NULL;
