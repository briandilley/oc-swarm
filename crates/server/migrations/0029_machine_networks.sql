-- How a machine's sandboxes connect. NULL until an administrator has chosen, and nothing can
-- run there before that.
ALTER TABLE machines ADD COLUMN network text CHECK (network IN ('normal', 'proxy'));
-- All had the proxy until now, and an update never opens one.
UPDATE machines SET network = 'proxy';

-- What a sandbox has according to its host. NULL while it doesn't run.
ALTER TABLE sandboxes ADD COLUMN network text CHECK (network IN ('normal', 'proxy'));
-- Nobody knows, because the host hasn't said since the server was restored.
ALTER TABLE sandboxes ADD COLUMN network_unknown boolean NOT NULL DEFAULT false;

-- Whether the host's worker says what its sandboxes have. NULL until it first connects.
ALTER TABLE hosts ADD COLUMN tells_networks boolean;
UPDATE hosts SET tells_networks = false WHERE last_seen_at IS NOT NULL;
