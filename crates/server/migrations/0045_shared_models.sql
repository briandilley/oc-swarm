-- Lets someone who isn't an administrator add model servers. They can point the server at
-- addresses in the private network that way.
ALTER TABLE users ADD COLUMN may_add_models boolean NOT NULL DEFAULT false;

-- Self-hosted services that run AI models. Without an owner, only administrators manage it.
CREATE TABLE model_servers (
    id uuid PRIMARY KEY,
    owner_id uuid REFERENCES users ON DELETE SET NULL,
    name text NOT NULL,
    address text NOT NULL,
    -- Encrypted for this server at this address, so it can't be sent to another one.
    api_key bytea,
    -- How many requests it handles at once.
    most_requests integer NOT NULL CHECK (most_requests > 0),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX model_servers_name ON model_servers (owner_id, lower(name));

-- What people can share of them.
CREATE TABLE shared_models (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    server_id uuid NOT NULL REFERENCES model_servers ON DELETE CASCADE,
    -- What its server calls it.
    model text NOT NULL,
    -- What people call it.
    name text NOT NULL,
    protocol text NOT NULL,
    -- In tokens, like the next one.
    context integer NOT NULL CHECK (context > 0),
    longest_answer integer NOT NULL CHECK (longest_answer BETWEEN 1 AND context),
    tools boolean NOT NULL,
    pictures boolean NOT NULL,
    -- Nobody can see or use it otherwise.
    published boolean NOT NULL,
    -- Fewer at once than its server handles, if set.
    most_requests integer CHECK (most_requests > 0),
    UNIQUE (server_id, model)
);

CREATE UNIQUE INDEX shared_models_name ON shared_models (lower(name));

-- Lets one person, everyone in one group, or everyone use one model. The last has neither.
CREATE TABLE model_grants (
    model_id uuid NOT NULL REFERENCES shared_models ON DELETE CASCADE,
    user_id uuid REFERENCES users ON DELETE CASCADE,
    group_id uuid REFERENCES groups ON DELETE CASCADE,
    CHECK (num_nonnulls(user_id, group_id) <= 1),
    UNIQUE NULLS NOT DISTINCT (model_id, user_id, group_id)
);

CREATE INDEX model_grants_user ON model_grants (user_id);
CREATE INDEX model_grants_group ON model_grants (group_id);

-- Who may use which model right now. All access checks read this.
CREATE VIEW model_users AS
SELECT model_id, g.user_id FROM model_grants g JOIN shared_models s ON s.id = model_id
WHERE s.published AND g.user_id IS NOT NULL
UNION
SELECT model_id, m.user_id FROM model_grants g JOIN shared_models s ON s.id = model_id
    JOIN group_members m USING (group_id)
WHERE s.published
UNION
SELECT model_id, u.id FROM model_grants g JOIN shared_models s ON s.id = model_id CROSS JOIN users u
WHERE s.published AND g.user_id IS NULL AND g.group_id IS NULL;
