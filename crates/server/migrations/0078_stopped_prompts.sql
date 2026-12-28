-- One without a session is of a prompt that was stopped before it arrived. It is refused if it still does.
ALTER TABLE prompt_ids ALTER COLUMN session_id DROP NOT NULL;
