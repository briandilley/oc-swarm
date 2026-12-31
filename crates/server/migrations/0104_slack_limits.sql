-- What a channel may use in a day, and settings of its own.
ALTER TABLE slack_bot
    -- For each channel. Missing if there is no limit.
    ADD COLUMN daily_tokens bigint CHECK (daily_tokens > 0);

-- Those of single channels. They stay when a channel is turned off, so that it doesn't come back with
-- looser ones.
CREATE TABLE slack_settings (
    channel text PRIMARY KEY,
    -- Whether these count, and not the bot's. All or none, so that nobody has to guess.
    own boolean NOT NULL,
    commands text NOT NULL DEFAULT 'always'
        CHECK (commands IN ('always', 'listed', 'never')),
    allowed_commands text[] NOT NULL DEFAULT '{}',
    work_for text[],
    allow_for text[],
    code text NOT NULL DEFAULT 'read' CHECK (code IN ('read', 'pull_requests')),
    daily_tokens bigint CHECK (daily_tokens > 0),
    -- Its own model, whether or not it has own settings. The bot's if there is no name. A name without
    -- a connection is one that was disconnected. The bot's could be of a service that the channel
    -- shouldn't use, so someone has to choose again.
    ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    model text NOT NULL DEFAULT ''
);

-- What counts in each channel. The limits of one row tell Postgres what it can't know. Otherwise it
-- expects millions of rows for a day's limits, and compiles each query for seconds.
CREATE VIEW slack_rules AS
SELECT c.id AS channel, r.*,
    CASE WHEN s.model <> '' THEN s.ai_connection_id ELSE b.ai_connection_id END AS ai_connection_id,
    CASE WHEN s.model <> '' THEN s.model ELSE b.model END AS model
FROM slack_channels c CROSS JOIN (SELECT * FROM slack_bot LIMIT 1) b
LEFT JOIN slack_settings s ON s.channel = c.id
CROSS JOIN LATERAL (
    SELECT s.commands, s.allowed_commands, s.work_for, s.allow_for, s.code, s.daily_tokens
    WHERE s.own
    UNION ALL
    SELECT b.commands, b.allowed_commands, b.work_for, b.allow_for, b.code, b.daily_tokens
    WHERE s.own IS NOT TRUE) r;

-- What the usage of a channel's sessions doesn't say.
CREATE TABLE slack_spent (
    channel text NOT NULL,
    day date NOT NULL,
    -- By sessions that are deleted.
    tokens bigint NOT NULL DEFAULT 0,
    -- Which part of the limit the channel heard of, in percent.
    warned int NOT NULL DEFAULT 0,
    PRIMARY KEY (channel, day)
);

-- What each channel has used today. The bot's daemons say that, and nobody else controls them.
CREATE VIEW slack_today AS
SELECT r.channel, day, daily_tokens,
    least(coalesce(p.tokens, 0) + coalesce((
        SELECT sum(input + output + reasoning + cache_read + cache_write)
        FROM usage u JOIN slack_threads t ON t.session_id = u.session_id
        WHERE t.channel = r.channel AND u.day = d.day), 0), 1000000000000000)::bigint AS tokens,
    coalesce(warned, 0) AS warned
FROM slack_rules r
    CROSS JOIN (SELECT (now() AT TIME ZONE time_zone)::date AS day FROM installation LIMIT 1) d
    LEFT JOIN slack_spent p USING (channel, day);

-- Which files a message has, and where Slack keeps them.
ALTER TABLE slack_messages DROP COLUMN files;
ALTER TABLE slack_messages ADD COLUMN files jsonb NOT NULL DEFAULT '[]';
