# Store central server data in PostgreSQL

PostgreSQL holds users, hosts, machines, access rules, tasks, audit events and the
server's copy of session history. Many hosts write history at once, and one
database keeps queries, migrations and tests simple. SQLite would remove a
service from small installations, but supporting both would double that work.

## Consequences

- Every installation runs PostgreSQL. Include it in the standard deployment
  and document backup and restore.
- Agent daemons still use OpenCode's own local database on each host.
