# The server merges for the bot in Slack

Some teams want to finish small changes in the thread. So an administrator can choose **Merge too**, for the bot or for one channel. It is off at first.
The whole design is in [its own document](../research/slack-bot.md).

**The agent asks with a tool, `merge_pull_request`, and the server does it.** Nothing about [how Git travels](0073-the-server-passes-on-git-for-the-bot-in-slack.md) changes: The
sandbox has no login, and a push only goes to the thread's own branch. Only the server ever has the login that can merge, for one repository.

**The agent only names the repository.** Which pull request that is comes from `slack_work`, where the server noted it. At GitHub, it also has to be open, and from the thread's
branch in the same repository. The merge names the commit that the server saw, so nothing that is pushed in between gets in.

**The server looks at the settings again right before each try.** Ending a draft takes a moment, and GitHub refuses until it has looked at the pull request again. An
administrator can take the permission back until then.

**GitHub's rules decide the rest.** Reviews and checks are set up there already, and the bot's app follows them like anyone. We don't look at checks ourselves, because
we can't know which ones matter.

**Nobody is asked in the thread before a merge.** Questions there come from the daemon and are about commands. Somebody who may give the bot work and asks it to merge has
said what they want. But what an agent reads could trick it into merging without that, so the page says to protect the branch, and warns more
if commands don't ask either.

## What we didn't do

- **Merging other pull requests.** An agent could then be tricked into merging a stranger's.
- **GitHub's own merging once all checks pass.** It would happen later, when nobody looks at the settings here any more.
- **Taking back a merge.** Someone does that at GitHub.
