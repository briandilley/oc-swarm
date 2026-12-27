# Manage the swarm in web settings

Administrators manage users, groups, hosts, machines, access rules and environment
templates in the server's web settings, and PostgreSQL holds the only copy. An
earlier requirement kept these in Git as files. Files give reviewable history
and easy rebuilds, but every new person or machine would mean editing a file
and reloading the server.

## Consequences

- The audit log records who changed what, with the old and new values. It
  replaces Git history for these settings.
- Rebuilding an installation means restoring a database backup, so backup and
  restore must be documented and tested.
- Changes take effect immediately, without a reload.
- Settings the server needs before it can start, such as its address and
  database connection, stay in environment variables or secret files.
