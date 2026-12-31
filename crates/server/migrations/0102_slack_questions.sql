-- What agents of the bot in Slack may do without asking, and who decides about the rest.
ALTER TABLE slack_bot
    ADD COLUMN commands text NOT NULL DEFAULT 'never'
        CHECK (commands IN ('always', 'listed', 'never')),
    -- How commands begin that nobody has to allow, if it is 'listed'.
    ADD COLUMN allowed_commands text[] NOT NULL DEFAULT '{}',
    -- Slack's IDs of the people who may give it work, and who may allow a command. Missing if that
    -- is everyone in the channel, so an empty list lets nobody.
    ADD COLUMN work_for text[],
    ADD COLUMN allow_for text[];

-- What a thread was asked. Kept until its message says how that ended.
CREATE TABLE slack_questions (
    -- What its buttons have.
    id uuid PRIMARY KEY,
    channel text NOT NULL,
    thread text NOT NULL,
    -- Missing until Slack has it.
    message text,
    session_id uuid REFERENCES sessions ON DELETE SET NULL,
    -- The daemon's ID for it.
    question text NOT NULL,
    -- What someone clicked, if that is what the agent got.
    answer text CHECK (answer IN ('once', 'session', 'refuse')),
    answered_by text,
    UNIQUE (session_id, question)
);
