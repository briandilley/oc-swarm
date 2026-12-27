-- How a machine's sandboxes connect. NULL until an administrator has chosen, and nothing can
-- run there before that.
ALTER TABLE machines ADD COLUMN network text CHECK (network IN ('normal', 'proxy'));
-- All had the proxy until now, and an update never opens one.
UPDATE machines SET network = 'proxy';

-- What a sandbox has according to its host. NULL while it doesn't run.
ALTER TABLE sandboxes ADD COLUMN network text CHECK (network IN ('normal', 'proxy'));
