-- Where a sandbox has its workspace, as its host says. Work that runs directly on a host can't have
-- it at the usual place.
ALTER TABLE sandboxes ADD COLUMN workspace text NOT NULL DEFAULT '/workspace';
