# GitHub's own `gh` connects accounts, with a short code

People connect GitHub by entering a short code there. GitHub's own program `gh`, unchanged, asks for the code and gets the login, in a
container beside the server. This takes the place of [an app for each person](0031-each-person-has-their-own-github-app.md).

That app was safer, because it only reached chosen repositories. But people went through three pages at GitHub, could connect one account
only, and couldn't open pull requests in projects of others. For those, they had to sign in to `gh` in each sandbox anyway, with a login that
reaches everything.

| | Reaches | Ends by itself | Pages at GitHub |
| --- | --- | --- | --- |
| **`gh`, with a code** | Everything that the account does | After 8 hours, renewed by the server | One |
| App of each person | Chosen repositories | After 8 hours, renewed by the server | Three |
| An OAuth app of the swarm | Everything | Only if we build what `gh` has | One, and its owner could be anyone who runs a server |

**We don't use the client of `gh` in code of ours.** GitHub's program does everything that only it should do, and we say to GitHub nothing that it
doesn't say itself. People see "GitHub CLI" there, and the page and OpenCode explain why.

## What it costs

- **A login now reaches a whole account,** also its organizations and later repositories. GitHub can't limit that. All pages and guides that lead
  there say so first.
- **Someone can be talked into entering a stranger's code.** Nothing technical stops that, for any program with such codes. That was the reason
  against it in ADR 0031. Now we accept it, and the page and OpenCode say to only enter a code that one's own swarm shows.
- **Anyone who has the code can enter it, also with another account.** So no sandbox gets a new account before its owner has seen its name and said
  that it is theirs.

## Where the login is

- The container `github` has no network, no secret of the server, and nothing on a disk. The server opens its connections, and only to `github.com`
  and `api.github.com`. What goes through them is encrypted between `gh` and GitHub.
- The server keeps the login and what renews it, encrypted. `gh` only gets them in memory, for one job.
- **GitHub ends the old login before the new one arrives.** So nothing ever kills `gh` meanwhile, and the container holds a new login until the
  server has saved it. If the server crashes at that very moment, or GitHub takes longer than a normal stop waits, the login is lost, and its
  owner connects again.
- Sandboxes get the current login in the same way as before, each time that `git` or `gh` asks. No host and no sandbox gets what renews it.
- `gh` also takes a login that never ends by itself, if GitHub gives one. The swarm ends such a one at once, because a copy of it would work forever.

## Several accounts

- The server chooses for each repository: the account of the session if it fits, otherwise the one that may do the most there. A person can
  choose with `SWARM_GITHUB`.
- `git` only says which host it wants, so our helper finds the repository in what started it. **That is only a hint.** It can't open an account
  that isn't on for this sandbox, and the answer is the same whether a repository doesn't exist or another account would reach it.
- **If GitHub doesn't say what an account may do, that isn't a no.** The usual account, or that of the session, stays. Another one could otherwise
  comment in public under the wrong name. Only for a private repository, an account that surely reaches it takes the place of the usual one.
- If several fit equally well, a new session asks. An agent that starts one hears that its person has to choose, without the names. Plans and
  phones can't ask, so they get the usual one of those.
- Commits in a session's folder have the name of its account.

## Sandboxes that may not have it

A session in a sandbox of its own can start from a private repository. Before, that sandbox got a login for only this repository. `gh` can't
make those, so now **the login doesn't go there at all.** Git asks the server, at an address that counts for one attempt, and the server adds the
login. It passes on the two requests that read this one repository, and nothing else.

- The files go through the server, as terminals do. So there are limits: 2 GB and ten minutes for each, three at once for one person, and
  eight for all. Whoever starts more waits. Nothing is collected in memory, however large it is.
- The server only does that if the machine's rules allow `github.com`. Otherwise it would lead around them.
- It never does that for a sandbox directly on a host. Every program on that computer could listen at the address first, and answer with another
  repository.
- The agent starts after this has ended.

We could have let the worker do it. Then the host would have the login of a whole account for a sandbox that may not have it.

## From OpenCode

`/swarm-github` connects and disconnects accounts, and says once whether a new one gets into all personal sandboxes. **It can't change that
later,** because every program on a person's computer can use the token of OpenCode there. The switches are on the web page.

**A device can only do this since its owner agreed to it.** That is version 10 of the page where people approve devices
([ADR 0017](0017-devices-sign-in-with-a-code.md)). One that was approved for less reaches nothing through an account that was connected with a code:

- It gets no list of accounts, can't connect or disconnect any, and can't choose one for a session.
- A session that it starts, or a plan that it approves, never gets such an account for its repository. The server doesn't even ask GitHub, so the
  answer doesn't say whether there is such a repository.
- It can't start or tell an agent anything, or allow it something, in a sandbox that has the login. A prompt there reaches as much as an
  address does. It can still read, stop and refuse.
- The same goes for every agent of a plan that has one agent in such a sandbox, because they pass messages on. If such a device approved the
  plan, its agents can't write to one with the login either.
- It can't use ports of a sandbox that has the login. A debugger or a notebook there runs whatever it is told.

What it may still do:

- Try again to clone a repository that its owner chose on the web page for that session.
- Have all new sessions work without asking, if it was approved for that. It can't tell them what to do in a sandbox with the login.
- **What it began before a sandbox got the login goes on there:** agents at work, prompts that wait, programs in the background and
  connections to ports that are open. The server can't tell who caused what. Resetting the sandbox ends all of that.

We first let it start sessions from private repositories, as it could before. But a connection with an app only reached the repositories that
its owner had chosen, and an account reaches all of them. So the old approval would have meant more than it said. What it could do through a
connection with an app stays.

**Phones are the same,** and the page where people add them says it. All phones of a person work through one OpenCode, so the server can't tell
them apart. It only lets them use accounts once each of them was added since then. People sign out the older ones, and add them again.

**The list of all repositories needs version 12 of that page.** Version 10 lets a device start from every repository, but doesn't say that it sees all
their names. A device that was approved for 10 can do everything else as before. Browsers always get the list, and phones never do.

**We can't keep the list from other programs on the same computer.** Each can read the token of OpenCode there
([ADR 0017](0017-devices-sign-in-with-a-code.md)), and the server can't tell who asks with it. So the page says that such programs can see
the names too. What we do is less: no tool gives the list to an agent, and it is only in the part of the plugin that draws the terminal.

## What was seen at the real GitHub

On December 29, 2026, with `gh` 2.108.0, one account and none of our code: the login ended after 8 hours, and had the rights `gist`, `read:org`,
`repo` and `workflow`. Three times, a new login ended the one before. After `gh auth logout`, neither the login nor what renews it worked.

Nobody has seen yet how two accounts work side by side, how an organization with a sign-in of its own (SAML) behaves, or whether renewing counts
toward GitHub's limit of ten logins for each account and program.

## Consequences

- `gh` in the server's image has a fixed version, and the build compares its checksum. A newer one is a small change, and our tests run the real
  program against a made-up GitHub.
- If `gh` says things in other words one day, connecting stops with a message, and logins that exist go on until they end.
- Connections with an app go on. Their owners can connect the same account with a code, which keeps their switches and their name in
  commits. No page offers new ones any more. We remove the code for them in a later version.
- Devices and phones from before stay signed in. But as soon as someone connects an account with a code for their personal sandboxes, these
  devices can't work there until their owner approves them once more. We chose that over an approval that means more than it said.
