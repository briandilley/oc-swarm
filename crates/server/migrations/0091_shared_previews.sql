-- Ports of sandboxes that their owners show to others who are signed in. The link that leads to one is only
-- known by its hash. A port that is shared again gets a new row here.
CREATE TABLE shared_previews (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    sandbox_id uuid NOT NULL REFERENCES sandboxes ON DELETE CASCADE,
    port integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    link_hash bytea NOT NULL UNIQUE,
    ends_at timestamptz NOT NULL DEFAULT now() + interval '7 days',
    UNIQUE (sandbox_id, port)
);
