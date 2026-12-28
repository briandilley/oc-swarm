-- Where a host may send requests to models. Only administrators change this, and a host reaches
-- no other model server.
CREATE TABLE host_model_addresses (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    host_id uuid NOT NULL REFERENCES hosts ON DELETE CASCADE,
    address text NOT NULL,
    UNIQUE (host_id, address)
);

-- Which host reaches it. Without one, the swarm's server does. It goes along with its host,
-- because the same address means something else anywhere else.
ALTER TABLE model_servers ADD COLUMN host_id uuid REFERENCES hosts ON DELETE CASCADE;
CREATE INDEX model_servers_host ON model_servers (host_id);

-- Whether its worker can do that. Missing until it connects again.
ALTER TABLE hosts ADD COLUMN reaches_models boolean;

-- What people could use if they have access.
CREATE VIEW open_models AS
SELECT m.id FROM shared_models m JOIN model_servers s ON s.id = server_id
WHERE published AND (s.host_id IS NULL OR EXISTS (
    SELECT 1 FROM host_model_addresses a WHERE a.host_id = s.host_id AND a.address = s.address));

CREATE OR REPLACE VIEW model_users AS
SELECT model_id, g.user_id FROM model_grants g JOIN open_models s ON s.id = model_id
WHERE g.user_id IS NOT NULL
UNION
SELECT model_id, m.user_id FROM model_grants g JOIN open_models s ON s.id = model_id
    JOIN group_members m USING (group_id)
UNION
SELECT model_id, u.id FROM model_grants g JOIN open_models s ON s.id = model_id CROSS JOIN users u
WHERE g.user_id IS NULL AND g.group_id IS NULL;
