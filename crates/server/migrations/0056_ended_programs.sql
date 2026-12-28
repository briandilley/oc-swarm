-- What ended when a sandbox fell asleep, by name. Missing if its worker is too old to say. Goes
-- once the sandbox runs again.
ALTER TABLE sandboxes ADD COLUMN ended_programs text[];
