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
