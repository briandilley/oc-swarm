# The website

The rules for its content are under "Documentation" in the [main `AGENTS.md`](../AGENTS.md), and
[`CONTRIBUTING.md`](../CONTRIBUTING.md#the-website) says how to build it.

## Pull requests

**Show before and after.** A pull request that changes how the website looks has screenshots of both in its description:

- Build the branch that the pull request goes to, usually `develop`, and your own with `site/build`, and take the same part of the page from each, side by side.
- Always show a phone's width (390 px). Add a wide one (1440 px) if the page changed there too.
- If day and night differ in what changed, show both.
- Say in which browsers and widths you looked at it, and what you didn't check.

Pictures for a pull request never go into its own branch, or they would stay in the repository's history. Drop them into the
description on GitHub. Without a browser, push them to the branch `pr-screenshots`, in a folder with the number of the pull request,
and link them from `raw.githubusercontent.com`.
