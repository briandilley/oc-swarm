-- What the owner of a bot wrote in one of its sessions, for the thread to show as theirs before the answer comes.
-- Saved along with the prompt itself, so that the agent never gets something that the thread doesn't hear of.
CREATE TABLE bot_written (
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE,
    -- Chosen by a browser or a device, so only the session makes it unique.
    prompt_id uuid NOT NULL,
    -- With who wrote it from where, in Markdown. Emptied once the thread has it.
    text text NOT NULL,
    -- How many parts of that the thread has already.
    parts int NOT NULL DEFAULT 0,
    posted boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (session_id, prompt_id)
);

-- Who heard in a direct message that the bot's owner can read along. IDs are those of the service.
CREATE TABLE bot_told_of_owner (
    bot uuid NOT NULL REFERENCES bots ON DELETE CASCADE,
    person text NOT NULL,
    PRIMARY KEY (bot, person)
);
