# The server merges for bots

Some teams want to finish small changes in the thread. So the owner of a [bot](0079-a-bot-belongs-to-a-person.md) can choose **Merge too**. It is off at first.
The whole design is in [its own document](../research/slack-bot.md).

**The agent asks with a tool, `merge_pull_request`, and the server does it.** Nothing about [how Git travels](0081-the-server-passes-on-git-for-bots.md) changes: The
sandbox has no login, and a push only goes to the thread's own branch. Only the server ever has the login that can merge, for one repository.

**The agent only names the repository.** Which pull request that is comes from `bot_work`, where the server noted it. At GitHub, it also has to be open, and from the thread's
branch in the same repository, into the main branch.

**Someone in the thread presses a button before each merge,** whatever is chosen for commands, and also if they just asked for it in words. What an agent reads could otherwise trick it into
a merge. Only the owner can answer, until they let others do it too. The question comes from the server and not from the daemon, because nobody should be able to turn it off, or allow it for a whole thread.

**A yes is for what the question shows: one commit, a title and a branch that it goes into.** `bot_merges` keeps them. GitHub gets the commit with the merge, so nothing that is
pushed later gets in. If the title or the branch changed, nothing is merged. A new question replaces the one before.

**The server squashes, and writes the message itself.** It has the title that people saw, and nothing else from the agent. Otherwise an agent's text would be in the history of the main branch without
anyone having read it, where it can close issues or name people. A merge commit and a rebase keep the messages of all commits. So the server only uses those where squashing isn't allowed, and the question
says it. A yes to a question that didn't say it isn't enough.

**A thread isn't asked the same again and again.** Each question calls people, and a tricked agent could ask until someone gives in. For the same commit, a new one only comes 5 minutes
after an answer, or an hour after a question that nobody answered. That one may be far up by then.

**The agent doesn't wait for the answer.** People may take a day, and a waiting agent would hold a place of the bot. So it only hears that the thread was asked. The thread hears how it ended,
from the server.

**The server looks at the settings again right before each try.** Ending a draft takes a moment, and GitHub refuses until it has looked at the pull request again. The
owner can take the permission back until then.

**GitHub's rules decide the rest.** Reviews and checks are set up there already, and the bot's app follows them like anyone. We don't look at checks ourselves, because
we can't know which ones matter. The server only reads which ways to merge the rules allow, because GitHub refuses the others. The owner has to be allowed to merge there themselves, whoever presses the button. That person may not have read the code, or may have no access
at GitHub. So the page says to protect the branch, with a review that doesn't count any more after a new push. Checks alone don't help, because the agent writes the tests too.

## What we didn't do

- **Merging other pull requests.** An agent could then be tricked into merging a stranger's.
- **GitHub's own merging once all checks pass.** It would happen later, when nobody looks at the settings here any more.
- **Taking back a merge.** Someone does that at GitHub.
