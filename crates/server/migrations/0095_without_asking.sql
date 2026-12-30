-- Agents that work without asking. The server then answers their questions instead of their owners.
ALTER TABLE sessions
    ADD COLUMN without_asking boolean NOT NULL DEFAULT false,
    -- How much the commands of its subagents take that ran like that, as far as they were kept in full.
    ADD COLUMN unasked_bytes bigint NOT NULL DEFAULT 0;

-- Whether the owner ever saw it. If not, the server answered at once, and the conversation has an entry of
-- another type for it.
ALTER TABLE session_questions ADD COLUMN shown boolean NOT NULL DEFAULT true;
