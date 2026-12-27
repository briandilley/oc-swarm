-- The IDs that devices chose for their prompts. One that is sent again after a lost
-- connection counts once, and its device can ask whether it arrived.
CREATE TABLE prompt_ids (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES sessions ON DELETE CASCADE
);

CREATE INDEX prompt_ids_session ON prompt_ids (session_id);
