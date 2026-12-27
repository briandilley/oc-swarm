# GitHub issue tracker

Keep specs and tickets in [GitHub Issues](https://github.com/briandilley/oc-swarm/issues)
and manage them with `gh`. The repository is public, so leave out private details.

- A spec is an issue. Its tickets are sub-issues, linked with "blocked by" where
  order matters.
- Give each open ticket one status from [triage labels](triage-labels.md). While
  working on a ticket, replace that label with `in-progress`.
- Name the ticket in each commit: `Refs #N`, or `Closes #N` once every acceptance
  criterion is met and tested.
- After pushing, check off the criteria that now pass and comment with anything
  the next person needs to know. Leave the ticket open while any criterion is
  unmet.
- Put discussion in comments.
