# Git hosts enforce repository access

GitHub, GitLab, and other Git hosts enforce the repository, branch, and API
permissions of each Git connection. An environment's checkout list selects
what to fetch. We accept provider-specific limitations and sometimes unknown
scope to avoid maintaining a second authorization system across Git, SSH,
and provider APIs.

## Consequences

If a connection reaches 80 repositories and the user checks out two, code
with access to that connection may still reach all 80. Show the verified
scope or mark it unknown. Warn before enabling broad or unverifiable access.
Users who need narrower access must restrict the credential or branch rules
at the Git host. A task branch is a workflow convention unless the host
enforces it.
