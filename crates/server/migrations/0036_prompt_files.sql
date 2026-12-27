-- Files that people add to a prompt. They wait here until they are in the sandbox.
CREATE TABLE prompt_files (
    -- Chosen by the page or device that sends it, so that sending it again counts once.
    id uuid PRIMARY KEY,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- NULL until its prompt is sent. Without one, it goes after an hour.
    prompt_id text REFERENCES session_prompts ON DELETE CASCADE,
    -- Among the files of its prompt.
    position integer,
    name text NOT NULL,
    bytes integer NOT NULL,
    -- Differs each time it is sent, so that two attempts never mix.
    attempt uuid NOT NULL,
    complete boolean NOT NULL DEFAULT false,
    -- Where it is in the sandbox, from the folder of its session. Then its contents aren't here
    -- any more.
    saved_as text,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX prompt_files_owner ON prompt_files (owner_id);
CREATE INDEX prompt_files_prompt ON prompt_files (prompt_id);

-- Their contents, encrypted.
CREATE TABLE prompt_file_parts (
    file_id uuid NOT NULL REFERENCES prompt_files ON DELETE CASCADE,
    number integer NOT NULL,
    contents bytea NOT NULL,
    PRIMARY KEY (file_id, number)
);

-- Encrypted bytes don't get smaller.
ALTER TABLE prompt_file_parts ALTER COLUMN contents SET STORAGE EXTERNAL;
