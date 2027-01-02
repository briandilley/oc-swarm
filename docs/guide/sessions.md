# Sandboxes and the web page

![Riley's machines](../pictures/machines.png)

A **session** is a conversation with one agent. It works in a **sandbox** of yours on one of the **machines** that you may use.

**To write code, use [OpenCode](opencode.md).** The web page has the same sessions, for when you're on your phone or away from your
computer, and it's where you look after your sandboxes. This guide explains both.

If you have a [bot](bots.md#follow-its-work-from-opencode), **Sessions** also has **Sessions of your bots**, below your own.

## Your sandbox on a machine

**Set up your machines** on the first page lists every machine that you may use. Choose one or more
and start them together. If one is offline or fails, the others go on, and you can try it again
later. You get a sandbox on each that stays, and only do that once. The page then shows what is
done and what is left on each machine, such as signing in to your Claude or ChatGPT plan. You can leave the page and come
back, also on your phone.

It also shows whether your npm and `gh` logins in the sandbox still work, and lets you sign in there.
If it can't tell, it says so, and the login may still work. For any other tool, open a terminal.

All your sessions on the machine can work in this sandbox, each in a folder of its own with its own
copy of the code. Tools that you install and sign-ins such as `gh` are then there for every session. In containers, you and your agents
can also [install system packages](hosts.md#let-agents-install-system-packages), if the host's Docker is new enough and no administrator turned that off.

**The folders only keep work apart. They don't protect it.** Code that one session runs can read
and change the files of your other sessions there, and use everything you signed in to. For code
that you don't trust, choose **A new sandbox** when you start the session. Nobody else can use
your sandboxes.

**An unused sandbox [goes to sleep](#when-a-sandbox-goes-to-sleep),** and your next prompt wakes it up. Files stay, but programs in it end.

**Reset** replaces your sandbox with a new, empty one. The page first lists the sessions that
work in it and what they haven't committed or pushed. It doesn't list files that Git ignores,
such as `.env`, but those go too, with your sign-ins, installed tools, system packages and settings there. You
can still read those sessions, but they can't go on. To use a changed image or size of the
machine, reset your sandbox.

**Remove** deletes your sandbox, after it shows what goes with it. If no other machine
that you set up needs your Claude logins there, it also offers to sign you out.
If you added more sandboxes on that machine, **Delete** is next to each instead, and the last one
is removed like this.

### When a sandbox goes to sleep

Your files stay, but programs in it end, such as a development server. It wakes up with your next prompt, or once you open its files or a
terminal.

| Sandbox | Without use | If another session of yours needs its place |
|---|---|---|
| Yours that stays on a machine | Sleeps after 30 minutes, or what your administrator chose | Sleeps after 2 minutes |
| **A new sandbox** for a single session, or one that you added with **Create sandbox** | Never sleeps. It runs until you stop it | Sleeps after 2 minutes |

**Why another session needs its place:** you can only run a certain number of sandboxes at once on a machine, at first a single one. If a
prompt would need one more, the sandbox of yours that was unused the longest goes to sleep for it. Nobody else's does, and neither do those of
your [bots](bots.md).

**These keep a sandbox awake:**

- an agent that works, or that waits for a command or for your answer, which counts for a day
- a command that an agent left running in the background, for up to 8 hours
- a terminal where you typed, or a preview or port that was in use, in the last 30 minutes, or what your administrator chose. A preview or
  port alone does that for up to 8 hours
- files on their way in or out
- **Keep running** on the page of the sandbox, for as long as you choose there

Other programs don't, so choose **Keep running** if you need one for longer.

**The session says what happened** as soon as its sandbox sleeps: which other session needed the place, and which programs ended. Your
next prompt there says it again, and it stays in the conversation.

**If none of yours can go to sleep,** the prompt waits, and the session says what is in the way. Answer that agent or stop it, or stop a
sandbox on the page of the session that waits. You don't have to delete anything. If only sandboxes of your [bots](bots.md) are in the
way, there is nothing to stop there. They go to sleep after 30 minutes without use, or what your administrator chose.

## Start a session

Press **Start session**. Choose a machine, an [AI connection](ai.md) and a model, and write what the agent should do. You can
close the browser while it works.

**To work on existing code,** choose one of your repositories under **Git repository**, or paste any address. All that your
[accounts at GitHub](#your-repositories-at-github) reach are in the list, and those that you used in the last 30 days come first. Type to find one. It's the same
[as in OpenCode](opencode.md#choose-a-repository), with the same addresses. Choose a branch if you don't want the usual one.

Without an account, **Connect GitHub to see your repositories** leads to the page for that. **Back to your new session** then has everything
that you had filled in, except files. If something can't work on this machine, the page says so before you start.

The sandbox clones the repository before the agent starts. If that fails, the session's page
says why and lets you try again.

- The clone has the last 50 commits. An agent that needs more can run `git fetch --unshallow`.
- Submodules and files in Git LFS aren't downloaded.
- The machine's image needs Git and `ca-certificates`. [The standard setup](hosts.md#the-image-and-its-script) has both.
- If the machine uses the proxy, the Git host has to be among its approved sites.

**Agents follow the repository's `AGENTS.md`,** and can use the skills in its `.agents/skills`
and `.opencode/skills` folders. They ignore its `opencode.json`, and the agents, commands,
plugins and MCP servers in `.opencode`, because those could run programs or change what an
agent is allowed to do.

**Agents also know where they work,** such as how to install software in their sandbox and what they can reach. Your administrators
[can change that text](hosts.md#what-agents-are-told). To read what one got, press **What this agent was told** on the session's page.

## Answer an agent

![The agent asks before it runs a command](../pictures/session.png)

An agent reads and changes files in its session's folder by itself. In your sandbox, it asks
before it uses other files, and before it runs a command. You see exactly what would run:

- **Allow once**
- **Allow for this session** also allows similar commands. The page says which.
- **Refuse.** Give a reason, and the agent tries something else. Without one, it stops.
- **Allow this and everything after it** lets this agent [work without asking](#let-an-agent-work-without-asking).

It waits for you however long that takes. Send another prompt while it works to correct it, and it reads that before its next
step. **Stop** ends what it does, with every command it started. **Show changes** compares
the session's files with how they were when it started.

## Let an agent work without asking

Press **Asks first** below the prompt on a session's page, and choose **Work without asking**. The agent then runs every command by itself, also
one that waits for your answer. To go back, choose **Ask first**. That counts from the next command on.

The first time, the page says what this means for your sandbox, your other sessions there and your network. You read that once, here or in
OpenCode, and later only what is new. The agent still asks before it uses tools that you share. [The guide for
OpenCode](opencode.md#let-an-agent-work-without-asking) has the rest.

- **For all new sessions,** open **How your sessions work** in the menu with your name. When you start a session, you can still choose
  something else for that one.
- **If a session asks first although you chose otherwise,** its page says why. Either you haven't read yet what this means on its machine, or an
  administrator turned it off there.
- **The conversation shows what ran without asking,** also what subagents ran. For very many commands of subagents, only the beginning of each is kept.
- **If an agent works for hours without you,** such as because it goes round in circles, [you hear of it](#agents-that-work-for-long).

## Agents that work for long

If an agent has worked for 4 hours since your last prompt or answer, the list of sessions says **Has worked for 4 hours**, and so does its
page, next to **Stop**. [OpenCode](opencode.md#agents-that-work-for-long) and your [phone](phone.md#notifications) tell you too. The agent
goes on.

To hear of it earlier, later or not at all, open **How your sessions work** in the menu with your name. Under **Tell me when an agent works
for long**, choose from an hour to 24 hours, or **Never**. That counts at once, also for agents at work. The time while an agent waits for
something isn't counted.

## Files

**Add files** sends files along with a prompt, such as a screenshot or a log. You can also drop
them anywhere on the page or paste them. A prompt can have up to 10 files with 200 MB together.
The agent finds them in the `.swarm-files` folder of its session, which Git and **Show changes**
leave out. Files from [OpenCode Mobile](phone.md#files) get there too. The AI also sees PNG, JPEG, GIF
and WebP pictures, if its model can. The conversation says whether it did. On an iPhone, choose **Pictures** for photos, because **Any files** gives the
agent a format that the AI can't see. The server keeps files encrypted until the agent has them, and then deletes them.

If the host's connection is slow, a large file needs its time: 200 MB take about 14 minutes with 2 Mbit/s. The prompt waits
for it. If the connection breaks, the file that was on its way starts over. Up to 400 MB of your files can wait at once. If the
server's disk has less than 2 GB free, it takes none until an administrator makes room. Prompts without files still work.

**Files** on the page of a sandbox or a session shows what is in it. You can read text and look
at pictures there, download files and folders, and upload files of up to 1 GB. A folder arrives
as one zip file. If the connection breaks during an upload, **Try again** sends the same file.
To change, move or delete files, ask the agent or use a terminal.

Hidden files can contain saved logins, such as the one of `gh` in your sandbox. The page only
shows them if you ask, and leaves them out of a folder's download unless you include them. Take
care where you keep such a download.

## Terminals

**Open a terminal** on the page of a session or sandbox gives you a shell in it. It goes on while you close the page, until you
sign out or for a day after you last used it. On a phone, **Text box** lets you write and paste with the usual keyboard.

The server passes a terminal on, so whoever runs it could read along, and so could programs in the sandbox. Nothing is recorded.

## See a development server

![A session with the preview of a site next to the conversation](../pictures/session-preview.png)

**Show preview** on the page of a session opens the site that runs in its sandbox next to the conversation, so you see what the
agent changes. It shows whatever answers with web pages there, with any framework, but no native apps. Only you see it, unless you [share it](#share-a-preview). If nothing runs yet, **Ask the agent to start the site** sends the agent a prompt that you can read
first. On a phone or in a narrow window, switch between **Chat** and **Preview**. In Firefox and Safari, you always switch, because a
page there could get what you type to the agent next to it.

Before the first preview of a sandbox, the page says what a preview can do. Only open one if you trust the code in there that far, and
don't enter passwords there that you use anywhere else.

Above the preview, you choose the port and find these:

- **Hide chat** gives the preview the whole width. **Hide preview**, above the conversation, does the opposite.
- **Reload preview** starts again at the site's first page.
- **Open in tab** shows the same site in a tab of its own. Use it if your site has a sign-in, because that may not work next to the
  conversation. Links to other websites don't open there either, and neither do links of your site that open a new tab, nor the
  browser's own dialogs, such as for printing. If the tab was there first, showing the site next to the conversation signs you
  out of it in the tab.
- **Share** lets others open it too. See [Share a preview](#share-a-preview).
- **Close preview** ends it. If you also opened it in a tab, that one goes on until you close it on the sandbox's page.

A hostile site can try to take over your keyboard while you write to the agent. The page then closes the preview and says so, but a
character or more may have gone there. It can't always notice, so look where your text appears before you write something private.

**Your browser doesn't show the preview here?** Choose **Open in tab**. Without a domain, your browser asks about the certificate of
previews there once, and then **Try again** shows it next to the conversation. We tried this in
Chromium and in Safari on an iPhone. Nobody has tried it in Firefox yet, so other browsers may only show previews in a tab.

You see previews of one sandbox at a time. Opening one of another sandbox closes the first, and the page tells you before. The page
of a sandbox lists all its programs that wait for connections under **Ports**, and **Open preview** there opens a tab.

If the swarm has a domain, an administrator has to [set up previews](domain.md#previews-with-a-domain) first.

**In OpenCode already?** Run [`/swarm-ports`](opencode.md#use-ports-of-a-sandbox) there, choose the port and then **Open in browser**. The site
opens at an address of your own computer. That also works without previews, and for databases. Use the preview here to see the
site next to the conversation, on your phone, or to share it.

### Share a preview

**Share**, above the preview and next to each port on the sandbox's page, makes a link that you can send to someone. Anyone who has
the link and an account on your server can open your site. Nobody else can. Copy the link right away, because it can't be shown again.

**They use your real running site.** What they submit, change or delete there happens in your sandbox. They see whatever answers on
that port, but not your conversation, files, terminal or other ports.

They see that you shared it and what a preview can do, and then choose **Open preview**. It opens in a tab.

Choose **Shared** and then **Stop sharing** to end it. The sandbox's page also lists what you share under **Shared ports**, even while
the sandbox doesn't run. That closes it for everyone at once, and your own preview goes on. It also ends
after 7 days, if you lose access to the machine, or if you reset or delete the sandbox. It only works while your sandbox and the site run. Visitors can't start
your sandbox, and don't keep it from falling asleep.

If you need a new link, stop sharing and share again. Administrators don't get a list of what you share.

## Your repositories at GitHub

Run `/swarm-github` in OpenCode and choose **Get a code**. OpenCode shows a short code, copies it, and opens GitHub's page in your browser.
Enter the code there, and allow **GitHub CLI**. That is the name of GitHub's own tool, which gets the login for the swarm. OpenCode then asks whether
this is your account. Choose **Yes, for all my personal sandboxes**. If your computer was connected before the swarm had this, OpenCode has
you approve it once more first.

**Approve your other computers again too.** Until then, they can't start or continue sessions in sandboxes that have the login, or start from your
private repositories. They can't use ports of those sandboxes either, or write to agents of a plan that has one there. Run `/swarm-github` on each.
If OpenCode doesn't know that command, [update the plugin](opencode.md#keep-it-up-to-date) first. Phones from before have to be signed out under **Where you're signed in**, and
[added again](phone.md), all of them.
Agents that work already when a sandbox gets the login can use it too, wherever you started them.

On the web page, open **Git connections** in the menu under your name, and press **Connect GitHub**. The steps are the same: **Copy code**, **Open
GitHub**, and in the end **Yes, use it**. Both also work if GitHub can't reach your server.

`git` and `gh` then work in all your personal sandboxes, also in later ones, if the machine's image has them, as [the standard setup](hosts.md#the-image-and-its-script) does. **Set up
your machines** and **Git connections** have a switch for each sandbox. OpenCode can't change those later, because every program on your computer could do
the same.

**Any code in a sandbox that has the connection can read and change every repository that your account reaches,** also those of your
organizations and later ones. It can open, approve and merge pull requests, change GitHub Actions workflows, and write gists. GitHub can't
limit this login to some repositories. An agent that [works without asking](opencode.md#let-an-agent-work-without-asking) can do all of this without
asking you. You can turn it off for each sandbox, and a new sandbox for a single session only gets it if you say
so.

**Only enter a code that your own swarm shows you.** Whoever sends you one wants to get into your account.

- **Private repositories without the login:** a session can start from one also in a sandbox that doesn't have the connection. The server then
  gets the repository, up to 2 GB, and the login never gets into that sandbox. Cloning fails if the sandbox takes almost nothing for
  5 minutes. The machine's rules have to allow `github.com`. This doesn't work
  for sandboxes [directly on a host](directly-on-a-host.md).
- **More than one account,** such as one for work: choose **Connect another account**, in OpenCode or on the page. GitHub takes the account that your browser is signed in to,
  so change that there first. For each repository, the swarm takes the account that may do the most there. A new session asks if several fit
  equally well, and its commits have the name of its account. Plans and phones don't ask, and take the usual one of those. The **usual account** counts for everything else. In a sandbox,
  `SWARM_GITHUB=riley-work gh pr list` takes another one for a single command.
- **An organization is missing:** if it has a sign-in of its own (SAML), open `github.com/orgs/NAME/sso` with its name, sign in there, and connect
  your account again. An organization can also ask its owners to allow GitHub CLI first.
- **`gh` says that it can't reach GitHub:** on a machine that uses the proxy, it needs `api.github.com` among the approved sites. New machines have
  it, and so do older ones whose list nobody changed. The sandbox's page says so too.
- **You connected GitHub earlier, with an app of your own:** that goes on working, only for the repositories that you chose. The page offers to
  connect again, so that everything works. Your switches and your name in commits stay. Then delete the app at GitHub, as the page says.

**Disconnect** ends the login at GitHub too.

## When something gets in the way

- **An agent was interrupted.** Its session says why and waits for you. That happens when its
  machine restarts or loses contact with the server for too long, when you lose access to the
  machine, or when you disconnect its AI connection. Nothing goes on or runs again by itself. Send a prompt to continue.
- **The host is offline.** You can still read your sessions. The page says whether the
  agent may have done more than you see, and the rest appears once the host is back.
- **A prompt couldn't begin for a day,** for example because its host was offline. It is taken back, and the session tells
  you to send it again.

**Delete** on a session's page removes the conversation and its files: only its folder in your
sandbox, or the whole sandbox if it had its own. If the host is offline, its own copy goes as
soon as it is back. Copies in backups stay until those are deleted.
