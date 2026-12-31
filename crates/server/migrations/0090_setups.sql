-- What administrators have done with a machine's image before sandboxes are made from it. See ADR 0072.
ALTER TABLE machines
    -- Runs once on its host. Empty if sandboxes use the image as it is.
    ADD COLUMN script text NOT NULL DEFAULT '',
    -- The sha256 of the standard script when somebody saved this one, to notice that it has changed since.
    ADD COLUMN script_standard bytea,
    -- The name of the backend, the image and the script together, see `setups::name`. Missing if it has no
    -- containers.
    ADD COLUMN setup bytea CHECK (length(setup) = 32);
UPDATE machines m SET setup = sha256(
    convert_to(backend, 'UTF8') || '\x00'::bytea || convert_to(image, 'UTF8') || '\x00'::bytea)
FROM hosts h
WHERE h.id = host_id AND EXISTS (
    SELECT 1 FROM jsonb_array_elements(h.backends) b
    WHERE b->>'name' = m.backend AND b->'containers' = 'true');

-- The last one that worked for a machine, while that has another one that didn't yet.
CREATE TABLE earlier_setups (
    machine_id uuid PRIMARY KEY REFERENCES machines ON DELETE CASCADE,
    sha256 bytea NOT NULL CHECK (length(sha256) = 32),
    backend text NOT NULL,
    image text NOT NULL,
    script text NOT NULL
);

-- How far each host is with those of its machines, as it said last.
CREATE TABLE host_setups (
    host_id uuid NOT NULL REFERENCES hosts ON DELETE CASCADE,
    sha256 bytea NOT NULL CHECK (length(sha256) = 32),
    -- Rises when an administrator wants it done again. In milliseconds since 1970, so that it also rises
    -- if this was forgotten meanwhile. 0 if nobody did.
    asked bigint NOT NULL DEFAULT 0,
    state text NOT NULL DEFAULT 'waiting'
        CHECK (state IN ('waiting', 'downloading', 'running', 'saving', 'ready', 'failed')),
    -- Since when it is in this state.
    since timestamptz NOT NULL DEFAULT now(),
    problem text NOT NULL DEFAULT '',
    -- The end of what a failed script said. Only for administrators, because it may repeat secrets.
    output text NOT NULL DEFAULT '',
    -- What new sandboxes can be made from. Missing if there is nothing yet.
    made_at timestamptz,
    seconds integer,
    size_bytes bigint,
    missing text[],
    CHECK (num_nulls(made_at, seconds, size_bytes, missing) IN (0, 4)),
    PRIMARY KEY (host_id, sha256)
);

-- What all results take on its disk. Missing until it says so.
ALTER TABLE hosts ADD COLUMN setups_bytes bigint;

ALTER TABLE sandboxes
    -- Like `image`, what it was made from. Missing if that was the image as it is.
    ADD COLUMN setup bytea CHECK (length(setup) = 32),
    -- That had failed, so it was made from the machine's earlier one.
    ADD COLUMN earlier_setup boolean NOT NULL DEFAULT false;

-- With the standard script, agents can also get other versions of Node with mise. New machines allow what that
-- needs. Those that exist stay as they are, because their administrators may have relied on the list.
ALTER TABLE machines ALTER COLUMN destinations SET DEFAULT ARRAY[
    'github.com', 'api.github.com', 'codeload.github.com', '*.githubusercontent.com',
    'gitlab.com', 'bitbucket.org', 'codeberg.org',
    'github.com:22', 'gitlab.com:22', 'bitbucket.org:22', 'codeberg.org:22',
    'registry.npmjs.org', 'registry.yarnpkg.com',
    'nodejs.org', 'mise-versions.jdx.dev', 'tuf-repo-cdn.sigstore.dev',
    'pypi.org', 'files.pythonhosted.org',
    'crates.io', 'index.crates.io', 'static.crates.io',
    'proxy.golang.org', 'sum.golang.org',
    'rubygems.org', 'index.rubygems.org',
    'repo.maven.apache.org', 'repo1.maven.org',
    'deb.debian.org', 'security.debian.org',
    'archive.ubuntu.com', 'security.ubuntu.com', 'ports.ubuntu.com',
    'dl-cdn.alpinelinux.org'
];
