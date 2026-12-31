-- A user that is no person. Nobody can sign in as it, and it can't manage anything.
ALTER TABLE users
    ADD COLUMN bot boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT users_bot_check CHECK (
        NOT bot OR password_hash IS NULL AND NOT administrator AND NOT may_add_models);
CREATE UNIQUE INDEX users_one_bot ON users (bot) WHERE bot;

-- Whoever writes in Slack may be nobody in the swarm. So a bot only works on machines where its agents can't
-- reach the network of the host, however an administrator changes them later. Everything that starts, wakes or
-- goes on with a sandbox looks here, and whatever runs elsewhere stops like without access.
CREATE OR REPLACE VIEW runners AS
SELECT machine_id, user_id FROM (
    SELECT machine_id, user_id FROM runner_grants WHERE user_id IS NOT NULL
    UNION
    SELECT g.machine_id, m.user_id FROM runner_grants g JOIN group_members m USING (group_id)) granted
WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.id = user_id AND bot)
    OR EXISTS (SELECT 1 FROM machines m WHERE m.id = machine_id
        AND network = 'proxy' AND backend IS NOT NULL AND backend <> 'accounts'
        -- Nor may its agent daemon run directly on the host.
        AND NOT EXISTS (SELECT 1 FROM agents a WHERE a.host_id = m.host_id
            AND a.owner_id = granted.user_id AND a.backend = 'accounts'));

-- The bot in Slack, if an administrator connected one.
CREATE TABLE slack_bot (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    -- Owns its sessions, sandboxes and AI connections.
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    team_id text NOT NULL,
    team_name text NOT NULL,
    -- What Slack calls the bot, also in mentions.
    slack_user_id text NOT NULL,
    -- Encrypted. Missing after the encryption key was replaced.
    app_token bytea,
    bot_token bytea,
    machine_id uuid REFERENCES machines ON DELETE SET NULL,
    ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    model text NOT NULL DEFAULT ''
);

-- Where it may answer.
CREATE TABLE slack_channels (
    id text PRIMARY KEY,
    name text NOT NULL,
    -- How often someone joined or it was shared, and up to which of these the server looked who is
    -- there. So a restart in between forgets nobody.
    joins bigint NOT NULL DEFAULT 0,
    looked bigint NOT NULL DEFAULT 0,
    -- Why nobody may work there right now, such as a guest.
    problem text
);

-- Each has one session at a time. Kept when that is deleted, so that a reply can start another one.
CREATE TABLE slack_threads (
    channel text NOT NULL,
    -- The time of its first message, which is Slack's ID for it.
    thread text NOT NULL,
    session_id uuid UNIQUE REFERENCES sessions ON DELETE SET NULL,
    -- The message that says how far the agent is. Missing once that is over.
    status text,
    -- What the thread hears of the session's history comes after this entry.
    posted bigint NOT NULL DEFAULT 0,
    -- How many parts of the answer after that the thread has already.
    parts int NOT NULL DEFAULT 0,
    -- How the work ends, if the server knows more than the session does. Such as who stopped it, or that Slack
    -- didn't take an answer.
    note text,
    -- Since a restore, until the server knows what happened in the session after the backup was made. The
    -- thread heard all of that before, so it isn't posted again.
    quiet boolean NOT NULL DEFAULT false,
    used_at timestamptz NOT NULL DEFAULT now(),
    -- When the thread heard that its sandbox will be deleted.
    warned_at timestamptz,
    PRIMARY KEY (channel, thread)
);

-- Threads where no agent may work, and what they hear.
CREATE VIEW closed_slack_threads AS
SELECT channel, thread, session_id,
    CASE WHEN c.id IS NULL
        THEN 'Stopped, because an administrator turned the bot off in this channel.'
        ELSE 'Stopped. ' || problem END AS why
FROM slack_threads LEFT JOIN slack_channels c ON c.id = channel
WHERE c.id IS NULL OR problem IS NOT NULL;

-- Messages for the bot, saved before Slack hears that they arrived. Slack may send one twice.
CREATE TABLE slack_messages (
    channel text NOT NULL,
    -- Its time, which is Slack's ID for it.
    message text NOT NULL,
    thread text NOT NULL,
    author text NOT NULL,
    -- Emptied once the session has it.
    text text NOT NULL,
    files int NOT NULL,
    -- So that the session gets it once.
    prompt_id uuid NOT NULL DEFAULT gen_random_uuid(),
    received_at timestamptz NOT NULL DEFAULT now(),
    handled boolean NOT NULL DEFAULT false,
    PRIMARY KEY (channel, message)
);
CREATE INDEX slack_messages_waiting ON slack_messages (channel, thread) WHERE NOT handled;
