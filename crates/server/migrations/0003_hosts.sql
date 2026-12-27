-- Says more about an event, such as the old and new values.
ALTER TABLE audit_events ADD COLUMN detail text NOT NULL DEFAULT '';

CREATE TABLE hosts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- NULL until a worker joins with a code. The private key stays on the host.
    public_key bytea UNIQUE,
    platform text NOT NULL DEFAULT '',
    worker_version text NOT NULL DEFAULT '',
    last_seen_at timestamptz,
    -- Set when a known host connects with a version the server can't talk to.
    outdated boolean NOT NULL DEFAULT false
);

CREATE UNIQUE INDEX hosts_name ON hosts (lower(name));

-- At most one unused code for each host.
CREATE TABLE host_codes (
    host_id uuid PRIMARY KEY REFERENCES hosts ON DELETE CASCADE,
    token_hash bytea NOT NULL UNIQUE,
    expires_at timestamptz NOT NULL
);

-- People see machines without their hosts, so names are unique across the swarm.
CREATE TABLE machines (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    host_id uuid NOT NULL REFERENCES hosts ON DELETE CASCADE,
    name text NOT NULL,
    system text NOT NULL CHECK (system IN ('linux', 'windows', 'macos')),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX machines_name ON machines (lower(name));
CREATE INDEX machines_host ON machines (host_id);
