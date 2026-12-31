-- Bots that belong to people. Each is a user of its own that nobody can sign in as, so its sessions, sandboxes
-- and AI connections are apart from its owner's and from those of other bots.
ALTER TABLE users
    ADD COLUMN bot boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT users_bot_check CHECK (
        NOT bot OR password_hash IS NULL AND NOT administrator AND NOT may_add_models),
    -- Administrators choose who may have some.
    ADD COLUMN may_have_bots boolean NOT NULL DEFAULT false;

CREATE TABLE bots (
    id uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    -- Missing after that person was removed. Then it does nothing any more.
    owner_id uuid REFERENCES users ON DELETE SET NULL,
    name text NOT NULL,
    -- What its agents hear from its owner.
    instructions text NOT NULL DEFAULT '',
    service text NOT NULL CHECK (service IN ('slack', 'discord')),
    -- What it signs in to the service with, encrypted. Missing before its owner entered it, and after the
    -- encryption key was replaced.
    secrets bytea,
    -- What makes it the same bot in the service.
    identity text,
    -- What the service calls it, also in mentions.
    account text,
    -- The workspace or server that it is in.
    home text,
    home_name text NOT NULL DEFAULT '',
    -- Up to where the server read what happened there, if the service has something like that.
    got_to text,
    -- Its owner's own account in the service.
    owner_account text,
    owner_account_name text NOT NULL DEFAULT '',
    -- What it works with.
    machine_id uuid REFERENCES machines ON DELETE SET NULL,
    ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    model text NOT NULL DEFAULT '',
    -- Which commands someone has to allow.
    commands text NOT NULL DEFAULT 'never' CHECK (commands IN ('always', 'listed', 'never')),
    -- How commands begin that nobody has to allow, if it is 'listed'.
    allowed_commands text[] NOT NULL DEFAULT '{}',
    -- What it may do in repositories.
    code text NOT NULL DEFAULT 'pull_requests' CHECK (code IN ('read', 'pull_requests', 'merge')),
    -- What it may use in a day, all in all. Missing if there is no limit.
    daily_tokens bigint CHECK (daily_tokens > 0),
    -- By an administrator.
    stopped boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- Otherwise two could answer the same message.
    UNIQUE (service, identity)
);
CREATE UNIQUE INDEX bots_names ON bots (owner_id, lower(name));

-- Who may talk to a bot besides its owner. IDs are those of the service.
CREATE TABLE bot_guests (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    -- Everyone in a channel, or everyone with a role.
    kind text NOT NULL CHECK (kind IN ('person', 'channel', 'role')),
    id text NOT NULL,
    name text NOT NULL,
    -- Whether they can also answer what its agents ask, and whether something is merged.
    may_allow boolean NOT NULL DEFAULT false,
    may_merge boolean NOT NULL DEFAULT false,
    -- What a channel may use in a day.
    daily_tokens bigint CHECK (daily_tokens > 0),
    -- Whether a channel has only some of the bot's repositories.
    own_repositories boolean NOT NULL DEFAULT false,
    PRIMARY KEY (bot, kind, id),
    CHECK (kind = 'channel' OR daily_tokens IS NULL AND NOT own_repositories)
);

-- The code that shows which account in the service is that of a bot's owner. Only its hash is here.
CREATE TABLE bot_codes (
    bot uuid PRIMARY KEY REFERENCES bots ON DELETE CASCADE,
    code_hash bytea NOT NULL,
    expires_at timestamptz NOT NULL,
    -- Who sent it. Stays until the owner says whether that was them.
    account text
);

-- Accounts that sent a wrong one.
CREATE TABLE bot_code_tries (
    bot uuid NOT NULL REFERENCES bot_codes ON DELETE CASCADE,
    account text NOT NULL,
    wrong int NOT NULL DEFAULT 1,
    PRIMARY KEY (bot, account)
);

-- Those that may work: their owner is still there and may have bots, and no administrator stopped them.
CREATE VIEW working_bots AS
SELECT b.id, owner_id FROM bots b JOIN users o ON o.id = owner_id WHERE may_have_bots AND NOT stopped;

-- Which machines someone can use. A bot can use those of its owner, for as long as it may work. But whoever writes
-- to it may be nobody in the swarm, so its agents must not be able to reach the network of the host, however an
-- administrator changes the machine later. Everything that starts, wakes or goes on with a sandbox looks here, and
-- whatever runs elsewhere stops like without access.
CREATE OR REPLACE VIEW runners AS
WITH granted AS NOT MATERIALIZED (
    SELECT machine_id, user_id FROM runner_grants WHERE user_id IS NOT NULL
    UNION
    SELECT g.machine_id, m.user_id FROM runner_grants g JOIN group_members m USING (group_id))
SELECT machine_id, user_id FROM granted
UNION ALL
SELECT m.id, b.id
FROM granted g JOIN working_bots b ON b.owner_id = g.user_id
    JOIN machines m ON m.id = g.machine_id
WHERE network = 'proxy' AND backend IS NOT NULL AND backend <> 'accounts'
    -- Nor may its agent daemon run directly on the host.
    AND NOT EXISTS (SELECT 1 FROM agents a
        WHERE a.host_id = m.host_id AND a.owner_id = b.id AND a.backend = 'accounts');
