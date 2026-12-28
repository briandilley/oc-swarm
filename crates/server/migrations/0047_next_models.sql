-- What the owner of a session chose for it while it has another model. The session keeps that one
-- until the agent gets its next prompt, so that a turn ends with the model that it began with.
CREATE TABLE next_models (
    session_id uuid PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
    ai_connection_id uuid NOT NULL REFERENCES ai_connections ON DELETE CASCADE,
    model text NOT NULL
);

CREATE INDEX next_models_ai_connection ON next_models (ai_connection_id);

-- How often its owner chose another one. A device says which number it saw, so that a choice
-- counts once, and never replaces one that its owner didn't see.
ALTER TABLE sessions ADD COLUMN choices integer NOT NULL DEFAULT 0;
