-- Pages and devices choose IDs for files and prompts, so that sending one again counts once. Those
-- only have to differ for one person.

-- The file's own ID is ours from now on. Older ones keep theirs, which their contents are
-- encrypted for.
ALTER TABLE prompt_files ADD COLUMN chosen_id uuid;
UPDATE prompt_files SET chosen_id = id;
ALTER TABLE prompt_files ALTER COLUMN chosen_id SET NOT NULL;
CREATE UNIQUE INDEX prompt_files_chosen ON prompt_files (owner_id, chosen_id);
-- The new one also finds everything of one person.
DROP INDEX prompt_files_owner;

ALTER TABLE prompt_ids ADD COLUMN owner_id uuid REFERENCES users ON DELETE CASCADE;
UPDATE prompt_ids p SET owner_id = s.owner_id FROM sessions s WHERE s.id = session_id;
ALTER TABLE prompt_ids
    ALTER COLUMN owner_id SET NOT NULL,
    DROP CONSTRAINT prompt_ids_pkey,
    ADD PRIMARY KEY (owner_id, id);

-- Devices choose one for each AI connection that they add, which now is only for that.
ALTER TABLE ai_connections ADD COLUMN chosen_id uuid;
UPDATE ai_connections SET chosen_id = id WHERE device IS NOT NULL;
CREATE UNIQUE INDEX ai_connections_chosen ON ai_connections (owner_id, chosen_id);
