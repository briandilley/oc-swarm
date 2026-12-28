-- What the server shows phones if it has no domain. An authority signed these for its own addresses, and phones
-- are told to trust that authority. Its key is nowhere, so nobody can sign anything else with it.
CREATE TABLE phone_certificate (
    only_one boolean PRIMARY KEY DEFAULT true CHECK (only_one),
    -- What people install.
    authority bytea NOT NULL,
    -- One after the other, each for two years.
    certificates bytea[] NOT NULL,
    -- Of all of these. Encrypted with the server's key.
    key bytea NOT NULL,
    names text[] NOT NULL,
    made_at timestamptz NOT NULL
);
