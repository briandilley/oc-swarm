-- What a channel may use in a day, and settings of its own.
ALTER TABLE slack_bot
    -- For each channel. Missing if there is no limit.
    ADD COLUMN daily_tokens bigint CHECK (daily_tokens > 0);

ALTER TABLE slack_channels
    -- Whether these count, and not the bot's. All or none, so that nobody has to guess.
    ADD COLUMN own boolean NOT NULL DEFAULT false,
    ADD COLUMN commands text NOT NULL DEFAULT 'always'
        CHECK (commands IN ('always', 'listed', 'never')),
    ADD COLUMN allowed_commands text[] NOT NULL DEFAULT '{}',
    ADD COLUMN work_for text[],
    ADD COLUMN allow_for text[],
    ADD COLUMN code text NOT NULL DEFAULT 'read' CHECK (code IN ('read', 'pull_requests')),
    ADD COLUMN daily_tokens bigint CHECK (daily_tokens > 0),
    -- Its own model, whether or not it has own settings. The bot's if this is missing.
    ADD COLUMN ai_connection_id uuid REFERENCES ai_connections ON DELETE SET NULL,
    ADD COLUMN model text NOT NULL DEFAULT '';

-- What counts in each channel.
CREATE VIEW slack_rules AS
SELECT c.id AS channel, r.*,
    coalesce(c.ai_connection_id, b.ai_connection_id) AS ai_connection_id,
    CASE WHEN c.ai_connection_id IS NULL THEN b.model ELSE c.model END AS model
FROM slack_channels c CROSS JOIN slack_bot b CROSS JOIN LATERAL (
    SELECT c.commands, c.allowed_commands, c.work_for, c.allow_for, c.code, c.daily_tokens
    WHERE own
    UNION ALL
    SELECT b.commands, b.allowed_commands, b.work_for, b.allow_for, b.code, b.daily_tokens
    WHERE NOT own) r;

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
    CROSS JOIN (SELECT (now() AT TIME ZONE time_zone)::date AS day FROM installation) d
    LEFT JOIN slack_spent p USING (channel, day);

-- Which files a message has, and where Slack keeps them.
ALTER TABLE slack_messages DROP COLUMN files;
ALTER TABLE slack_messages ADD COLUMN files jsonb NOT NULL DEFAULT '[]';
