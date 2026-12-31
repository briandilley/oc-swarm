-- What agents are told about where they work. Without a text, it is the standard one of whatever version
-- of the server runs.
ALTER TABLE installation
    ADD COLUMN agent_text text,
    -- The sha256 of the standard one when somebody saved theirs, to notice that it has changed since.
    ADD COLUMN agent_text_standard bytea,
    ADD CONSTRAINT agent_text_with_standard CHECK ((agent_text IS NULL) = (agent_text_standard IS NULL));

-- The same for a machine that has its own. All others use that of the swarm.
ALTER TABLE machines
    ADD COLUMN agent_text text,
    ADD COLUMN agent_text_standard bytea,
    ADD CONSTRAINT agent_text_with_standard CHECK ((agent_text IS NULL) = (agent_text_standard IS NULL));

ALTER TABLE sessions
    -- What its agent was told, with everything filled in. It never changes, or AI services would have to
    -- read the whole conversation anew. NULL if it was told nothing.
    ADD COLUMN told text,
    -- Whether its agent knows that it can reach the internet, or only approved sites. NULL after a
    -- restore, because it may have heard something else since the backup.
    ADD COLUMN told_internet boolean,
    ADD CONSTRAINT told_with_internet CHECK (told IS NOT NULL OR told_internet IS NULL);
