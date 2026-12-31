ALTER TABLE bot_threads
    -- Who wrote the last message that an agent got. Whoever may only talk to the bot because of a role can lose
    -- that while the agent works.
    ADD COLUMN asked_by text,
    -- Whether people heard there how to start another conversation, if its service has no threads in direct messages.
    ADD COLUMN told_new boolean NOT NULL DEFAULT false,
    -- Whether someone started another conversation after this one. Nobody can write here any more.
    ADD COLUMN ended boolean NOT NULL DEFAULT false;
