-- Administrators can try a newer OpenCode than the one that came with this server. See ADR 0062.
ALTER TABLE installation
    -- Whether to look for new versions once a day. Nobody outside is asked before someone wants that.
    ADD COLUMN looks_for_versions boolean NOT NULL DEFAULT false,
    -- When it looked last, and when it got an answer last.
    ADD COLUMN looked_at timestamptz,
    ADD COLUMN looked_well_at timestamptz,
    -- Why it got none. Empty if it did.
    ADD COLUMN look_problem text NOT NULL DEFAULT '',
    -- OpenCode's newest release, and what the registry says about it.
    ADD COLUMN newest_version text,
    ADD COLUMN newest_published_at timestamptz,
    ADD COLUMN newest_fits_claude boolean;

ALTER TABLE agent_programs
    -- Whether it came with a version of the swarm. All others were built here, for a version of
    -- OpenCode that nobody has tested with it.
    ADD COLUMN tested boolean NOT NULL DEFAULT true,
    -- The plans that don't work with it. An administrator has to accept that before a host gets it.
    ADD COLUMN failing_plans text[] NOT NULL DEFAULT '{}'
        CHECK (failing_plans <@ ARRAY['claude', 'chatgpt'] AND (NOT tested OR failing_plans = '{}')),
    -- The source of the program that came with the server when this one was built, see `label.mjs`.
    -- After an update of the swarm, it is another one, and this program misses what is new in ours.
    ADD COLUMN built_beside text;

-- Since when each host should run what it should run. Missing if nobody ever chose.
ALTER TABLE hosts ADD COLUMN program_chosen_at timestamptz;

-- Each try of a version, also of those that no host may ever get. Only the others have a program.
CREATE TABLE tried_versions (
    -- As the builder calls it.
    id uuid PRIMARY KEY,
    version text NOT NULL,
    state text NOT NULL DEFAULT 'running'
        CHECK (state IN ('running', 'passed', 'refused', 'unfinished', 'stopped')),
    -- How each part of the check went. Empty while it runs.
    parts jsonb NOT NULL DEFAULT '[]',
    -- Why it was refused or didn't end, in words for people.
    problem text NOT NULL DEFAULT '',
    asked_by text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,
    program bytea REFERENCES agent_programs ON DELETE SET NULL,
    CHECK ((state = 'running') = (ended_at IS NULL)),
    CHECK (program IS NULL OR state = 'passed')
);
