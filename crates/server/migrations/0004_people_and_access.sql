-- NULL for the link that creates the first administrator.
ALTER TABLE setup_links ADD COLUMN user_id uuid UNIQUE REFERENCES users ON DELETE CASCADE;

CREATE TABLE groups (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX groups_name ON groups (lower(name));

CREATE TABLE group_members (
    group_id uuid NOT NULL REFERENCES groups ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    PRIMARY KEY (group_id, user_id)
);

CREATE INDEX group_members_user ON group_members (user_id);

-- Lets one person, or everyone in one group, run work on one machine.
CREATE TABLE runner_grants (
    machine_id uuid NOT NULL REFERENCES machines ON DELETE CASCADE,
    user_id uuid REFERENCES users ON DELETE CASCADE,
    group_id uuid REFERENCES groups ON DELETE CASCADE,
    CHECK (num_nonnulls(user_id, group_id) = 1),
    UNIQUE NULLS NOT DISTINCT (machine_id, user_id, group_id)
);

CREATE INDEX runner_grants_user ON runner_grants (user_id);
CREATE INDEX runner_grants_group ON runner_grants (group_id);

-- Everyone's direct and group access combined. All access checks read this.
CREATE VIEW runners AS
SELECT machine_id, user_id FROM runner_grants WHERE user_id IS NOT NULL
UNION
SELECT g.machine_id, m.user_id FROM runner_grants g JOIN group_members m USING (group_id);
