-- The ways of making sandboxes that each host's worker says it has.
ALTER TABLE hosts ADD COLUMN backends jsonb NOT NULL DEFAULT '[]';
-- Checked against that list instead.
ALTER TABLE machines DROP CONSTRAINT machines_backend_check;
