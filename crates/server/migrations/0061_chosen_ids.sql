-- Pages and devices choose IDs for what they send, so that sending it again counts once. Those only
-- have to differ for one person.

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

-- And one for each version of a plan that a local agent proposes. The plan's owner is always the
-- one who proposed it.
ALTER TABLE delegation_versions
    ALTER COLUMN id SET DEFAULT gen_random_uuid(),
    ADD COLUMN proposed_by uuid REFERENCES users ON DELETE CASCADE,
    ADD COLUMN chosen_id uuid;
UPDATE delegation_versions v SET chosen_id = v.id, proposed_by = owner_id
FROM delegations d WHERE d.id = delegation_id;
ALTER TABLE delegation_versions
    ALTER COLUMN proposed_by SET NOT NULL,
    ALTER COLUMN chosen_id SET NOT NULL;
CREATE UNIQUE INDEX delegation_versions_chosen ON delegation_versions (proposed_by, chosen_id);
