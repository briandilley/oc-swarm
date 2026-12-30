-- Agents that work without asking. The server then answers their questions instead of their owners.
ALTER TABLE sessions
    ADD COLUMN without_asking boolean NOT NULL DEFAULT false,
    -- How much the commands of its subagents take that ran like that, as far as they were kept in full.
    ADD COLUMN unasked_bytes bigint NOT NULL DEFAULT 0,
    -- Why it asks, if its owner didn't choose that.
    ADD COLUMN asks_because text CHECK (asks_because IN ('administrator', 'unread')),
    -- What its owner read about this in the plan that it belongs to. That counts for nothing else.
    ADD COLUMN read_parts text[] NOT NULL DEFAULT '{}',
    ADD CONSTRAINT asks_or_not CHECK (NOT without_asking OR asks_because IS NULL);

-- What someone wants for their new sessions. A session keeps its own once it has started.
ALTER TABLE users ADD COLUMN without_asking boolean NOT NULL DEFAULT false;

-- The same for the agents of a plan, as its owner approved it.
ALTER TABLE delegation_tasks
    ADD COLUMN without_asking boolean NOT NULL DEFAULT false,
    ADD COLUMN read_parts text[] NOT NULL DEFAULT '{}';

-- Which version of the page for approving devices its owner agreed to, so that a device only does what they
-- read there. Missing for browsers and phones. Everything until now was 8.
ALTER TABLE sign_ins ADD COLUMN agreed_to integer;
UPDATE sign_ins SET agreed_to = 8 WHERE device IS NOT NULL AND NOT phone;
ALTER TABLE device_requests
    ADD COLUMN agreed_to integer,
    -- The sign-in of a device that only asks to do more. It keeps that one, and the tools it shares.
    ADD COLUMN renews uuid REFERENCES sign_ins ON DELETE CASCADE;

-- Whether people can choose this for their sessions there.
ALTER TABLE machines ADD COLUMN may_work_without_asking boolean NOT NULL DEFAULT true;

ALTER TABLE session_questions
    -- Whether the owner ever saw it. If not, the server answered at once, and the conversation has an
    -- entry of another type for it.
    ADD COLUMN shown boolean NOT NULL DEFAULT true,
    -- Whether it was open when they chose that, which answered it.
    ADD COLUMN by_setting boolean NOT NULL DEFAULT false;

-- What people have read about that, once for all of their sessions. Each part has a version, which rises when
-- it says something else.
CREATE TABLE read_warnings (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    part text NOT NULL,
    version integer NOT NULL,
    PRIMARY KEY (user_id, part)
);
