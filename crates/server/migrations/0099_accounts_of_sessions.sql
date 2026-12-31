-- The account at GitHub that a session works with, if its owner has several. Without one, the usual account counts.
ALTER TABLE sessions ADD COLUMN git_connection_id uuid REFERENCES git_connections ON DELETE SET NULL;
CREATE INDEX sessions_git_connection ON sessions (git_connection_id) WHERE git_connection_id IS NOT NULL;

-- Whether its owner started it from where they haven't allowed the use of accounts that were connected with a code. It
-- never gets one then. Nobody knows that of those that still wait for their repository.
ALTER TABLE sessions ADD COLUMN without_github boolean NOT NULL DEFAULT false;
UPDATE sessions SET without_github = true WHERE clone IN ('waiting', 'failed');
-- The same for the sessions of a plan, by where it was approved.
ALTER TABLE delegations ADD COLUMN may_use_github boolean NOT NULL DEFAULT false;
