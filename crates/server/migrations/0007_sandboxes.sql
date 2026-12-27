-- How a machine makes sandboxes. Nothing can run there without a backend.
ALTER TABLE machines
    ADD COLUMN backend text CHECK (backend IN ('docker')),
    ADD COLUMN image text NOT NULL DEFAULT '',
    -- For each sandbox. 1000 is one processor.
    ADD COLUMN cpu_millis integer NOT NULL DEFAULT 2000 CHECK (cpu_millis BETWEEN 100 AND 1024000),
    ADD COLUMN memory_mb integer NOT NULL DEFAULT 4096 CHECK (memory_mb BETWEEN 64 AND 16777216);

-- What should exist on each host. Workers make it so and report back.
CREATE TABLE sandboxes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    machine_id uuid NOT NULL REFERENCES machines ON DELETE CASCADE,
    owner_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- Copied from the machine, so changing it doesn't affect existing sandboxes.
    backend text NOT NULL,
    image text NOT NULL,
    cpu_millis integer NOT NULL,
    memory_mb integer NOT NULL,
    -- A deleted sandbox stays here until its host has removed it.
    wanted text NOT NULL DEFAULT 'running' CHECK (wanted IN ('running', 'stopped', 'deleted')),
    -- What the host said last. NULL until it has answered the latest change.
    reported text CHECK (reported IN ('preparing', 'running', 'stopped', 'failed')),
    problem text NOT NULL DEFAULT '',
    -- Has run, so if it is missing its files are lost.
    has_run boolean NOT NULL DEFAULT false
);

CREATE INDEX sandboxes_machine ON sandboxes (machine_id);
CREATE INDEX sandboxes_owner ON sandboxes (owner_id);
