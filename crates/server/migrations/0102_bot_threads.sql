-- What bots do. A thread is a conversation in the service, by its channel and by what the service calls it there.
-- Each has one session at a time. Kept when that is deleted, so that a reply can start another one.
CREATE TABLE bot_threads (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    channel text NOT NULL,
    thread text NOT NULL,
    -- Whether nobody but the bot and one person is there.
    direct boolean NOT NULL,
    -- Who may talk to the bot because of what: the reason for the last message that an agent got. Work ends
    -- once that reason is gone.
    let_in_by text NOT NULL CHECK (let_in_by IN ('owner', 'person', 'channel', 'role')),
    let_in_id text NOT NULL,
    session_id uuid UNIQUE REFERENCES sessions ON DELETE SET NULL,
    -- The message that says how far the agent is. Missing once that is over.
    status text,
    -- What the thread hears of the session's history comes after this entry.
    posted bigint NOT NULL DEFAULT 0,
    -- How many parts of the answer after that the thread has already.
    parts int NOT NULL DEFAULT 0,
    -- How the work ends, if the server knows more than the session does. Such as who stopped it, or that the
    -- service didn't take an answer.
    note jsonb,
    -- Since a restore, until the server knows what happened in the session after the backup was made. The
    -- thread heard all of that before, so it isn't posted again.
    quiet boolean NOT NULL DEFAULT false,
    used_at timestamptz NOT NULL DEFAULT now(),
    -- When the thread heard that its sandbox will be deleted.
    warned_at timestamptz,
    PRIMARY KEY (bot, channel, thread)
);

-- Threads where no agent may work any more, because the bot is turned off, or because of what its owner changed.
CREATE VIEW closed_bot_threads AS
SELECT bot, channel, thread, session_id, w.id IS NULL AS turned_off
FROM bot_threads JOIN bots b ON b.id = bot LEFT JOIN working_bots w ON w.id = bot
WHERE w.id IS NULL OR CASE let_in_by
    WHEN 'owner' THEN owner_account IS DISTINCT FROM let_in_id
    ELSE NOT EXISTS (SELECT 1 FROM bot_guests g
        WHERE g.bot = bot_threads.bot AND kind = let_in_by AND g.id = let_in_id) END;

-- Messages for a bot, saved before the service hears that they arrived. It may send one twice.
CREATE TABLE bot_messages (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    channel text NOT NULL,
    -- What the service calls it. Later ones sort after earlier ones.
    message text NOT NULL,
    thread text NOT NULL,
    direct boolean NOT NULL,
    -- Whether it names the bot, or can only be for it.
    calls boolean NOT NULL,
    author text NOT NULL,
    -- Emptied once the session has it, like the files.
    text text NOT NULL,
    files jsonb NOT NULL DEFAULT '[]',
    -- So that the session gets it once.
    prompt_id uuid NOT NULL DEFAULT gen_random_uuid(),
    received_at timestamptz NOT NULL DEFAULT now(),
    handled boolean NOT NULL DEFAULT false,
    -- Whether the thread heard that the bot doesn't work for this person. Once is enough.
    turned_away boolean NOT NULL DEFAULT false,
    PRIMARY KEY (bot, channel, message)
);
CREATE INDEX bot_messages_waiting ON bot_messages (bot, channel, thread) WHERE NOT handled;

-- What a thread was asked. Kept until its message says how that ended.
CREATE TABLE bot_questions (
    -- What its buttons have.
    id uuid PRIMARY KEY,
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    channel text NOT NULL,
    thread text NOT NULL,
    -- Missing until the service has it.
    message text,
    session_id uuid REFERENCES sessions ON DELETE SET NULL,
    -- The daemon's ID for it.
    question text NOT NULL,
    -- What someone clicked, if that is what the agent got.
    answer text CHECK (answer IN ('once', 'session', 'refuse')),
    answered_by text,
    UNIQUE (session_id, question)
);

-- What the usage of a channel's sessions doesn't say.
CREATE TABLE bot_spent (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    -- Empty for the bot as a whole.
    channel text NOT NULL,
    day date NOT NULL,
    -- By sessions that are deleted. Only for channels, because the bot's own usage still has it.
    tokens bigint NOT NULL DEFAULT 0,
    -- Which part of the limit a thread heard of, in percent.
    warned int NOT NULL DEFAULT 0,
    PRIMARY KEY (bot, channel, day)
);

-- What bots with a limit have used today, and channels with one. A bot's daemons say that, and nobody else controls
-- them. The limits of one row tell Postgres what it can't know. Otherwise it expects far too many rows, and compiles
-- each query for seconds.
CREATE VIEW bot_today AS
SELECT bot, channel, day, daily_tokens,
    least(used.tokens, 1000000000000000)::bigint AS tokens, coalesce(warned, 0) AS warned
FROM (SELECT (now() AT TIME ZONE time_zone)::date AS day FROM installation LIMIT 1) d
CROSS JOIN LATERAL (
    SELECT id AS bot, '' AS channel, daily_tokens, (
        SELECT coalesce(sum(input + output + reasoning + cache_read + cache_write), 0)
        FROM usage u WHERE u.user_id = b.id AND u.day = d.day) AS tokens
    FROM bots b
    UNION ALL
    SELECT g.bot, g.id, daily_tokens, coalesce((
        SELECT s.tokens FROM bot_spent s
        WHERE s.bot = g.bot AND s.channel = g.id AND s.day = d.day), 0) + coalesce((
        SELECT sum(input + output + reasoning + cache_read + cache_write)
        FROM bot_threads t JOIN usage u ON u.user_id = t.bot AND u.session_id = t.session_id
        WHERE t.bot = g.bot AND t.channel = g.id AND u.day = d.day), 0)
    FROM bot_guests g WHERE kind = 'channel') used
LEFT JOIN bot_spent USING (bot, channel, day);
