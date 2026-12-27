-- The long-lived sandbox that a person has on a machine after they set it up.
ALTER TABLE sandboxes ADD COLUMN personal boolean NOT NULL DEFAULT false;

-- One for each person and machine. This is all that has to change to allow more. A sandbox that
-- was reset stays here until its host has deleted it, next to the new one.
CREATE UNIQUE INDEX sandboxes_personal ON sandboxes (machine_id, owner_id)
    WHERE personal AND wanted <> 'deleted';

-- Where a session works in a sandbox that it shares with others: `/workspace/` and this. NULL
-- if it has a sandbox of its own, as all had until now. Then it works in `/workspace`.
ALTER TABLE sessions ADD COLUMN folder text CHECK (folder ~ '^[0-9a-f-]{36}$');
ALTER TABLE deleted_sessions ADD COLUMN folder text;

CREATE INDEX sessions_sandbox ON sessions (sandbox_id);

-- Folders of deleted sessions. Each goes once its sandbox runs and the agent daemon has ended
-- everything that could still write there.
CREATE TABLE left_folders (
    sandbox_id uuid NOT NULL REFERENCES sandboxes ON DELETE CASCADE,
    -- Also the name of the folder.
    session_id uuid NOT NULL,
    PRIMARY KEY (sandbox_id, session_id)
);
