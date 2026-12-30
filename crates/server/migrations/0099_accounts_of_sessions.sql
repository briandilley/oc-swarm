-- The account at GitHub that a session works with, if its owner has several. Without one, the usual account counts.
ALTER TABLE sessions ADD COLUMN git_connection_id uuid REFERENCES git_connections ON DELETE SET NULL;
CREATE INDEX sessions_git_connection ON sessions (git_connection_id) WHERE git_connection_id IS NOT NULL;
