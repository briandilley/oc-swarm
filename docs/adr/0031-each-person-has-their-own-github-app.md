# Each person has their own GitHub App

**[ADR 0084](0084-githubs-own-gh-connects-accounts.md) has taken the place of this.** It still says how connections from before work.

People connect GitHub once on the web page, and `git` and `gh` work in the sandboxes they
choose. For that, each person makes a GitHub App of their own, with GitHub's own form, which the
page fills in. It belongs to them, serves only this connection, and they choose the
repositories it reaches. As [ADR 0001](0001-git-host-authorization.md) says, GitHub enforces
what it may do.

| | Only chosen repositories | Ends by itself | Who else holds a key to them |
| --- | --- | --- | --- |
| **App of each person** | Yes | After 8 hours, renewed by the server | Nobody |
| One app for everyone, or for each installation | Yes | The same | Whoever owns the app: its private key reaches every repository where it is installed |
| OAuth app | No, all of them | No | Whoever owns the app has its secret |
| Pasted fine-grained token | Yes, of one account | On a fixed day, then someone makes a new one | Nobody |

An app also works for a server that GitHub can't reach, because only the person's browser goes
back and forth. It needs no paid plan. The device flow needs no way back either, but someone can
trick a person into confirming a code, and it doesn't tie the login to their browser.

## How it works

1. The page sends GitHub's form for a new app. GitHub sends the browser back with a code, for
   which the server gets the app's client ID and secret. The app also has a private key. It
   could reach the repositories without its owner, so the server never reads it.
2. The person allows the app to act for them, and the server gets a login and what renews it.
   Then they choose repositories at GitHub.
3. Both ways back only count in the browser and sign-in where they began, once, and within an
   hour. The second one also needs a secret that only the server has.
4. `git` in a sandbox asks our helper each time it needs a login for `github.com`, and a small
   `gh` in front of the real one does the same. The question goes through the worker to the
   server, on a connection that only this sandbox has. The server decides, and answers with a
   login that works for at least 30 minutes. Nothing writes it to a file. We don't ship or
   download the real `gh`, because the image decides which tools a sandbox has. Ours is always
   there, so that it can say when the real one is missing, or when the machine doesn't allow
   `api.github.com`. A script that only looks for a program called `gh` therefore finds one. Without
   the real one, it ends with 127, like a shell that can't find a program.
5. The server renews a login once it has less time left, and after 30 days without use, because
   GitHub would end the connection after half a year. This needs no device of the person.

## Who has it

- The server keeps the client secret, the current login and what renews it encrypted, as it does
  with AI keys. The host sees the current login on its way through, so anyone with root on a host
  can read the logins in use there. Only register hosts trusted with them. It never gets the
  client secret or what renews the login.
- All code in a sandbox that has the connection can ask for the login, read it, and send it to
  wherever the sandbox may connect. It then reaches the chosen repositories. The page says so. So
  all personal sandboxes can get it at once, but sandboxes for a single session only if their
  owner turns it on.
- A sandbox without the connection gets the same empty answer as one whose owner has none, so
  code in there learns nothing.
- Only `https://github.com` gets it. Git decides that by the address it connects to, so other
  remotes, redirects and submodules elsewhere get nothing. Gists aren't included either.
- Nobody else can tell that a connection exists. It isn't in the audit log, like AI connections.
- The server takes everything that looks like a login at GitHub out of what agents say and do.

## Private repositories

- A session in a personal sandbox can start from a private repository if that sandbox has the
  connection. A sandbox for a single session doesn't need that. While the server clones there, it
  gets a login that can only read the repository that its owner chose. Each attempt has a secret of
  its own for this, which only counts in that sandbox and until Git has ended.
- Nothing from the repository runs meanwhile. Hooks, LFS and file system monitors are off, a
  repository can't bring filters of its own, and submodules aren't fetched.
- Each attempt has a login of its own, made from the one of the connection. The server ends it
  before the agent starts, so a copy of it is worth nothing by then. That doesn't disturb other
  clones or sandboxes, unlike renewing the login that they share. If GitHub isn't answering at that
  moment, the agent starts anyway, because a copy could only read what is in the sandbox already,
  and later changes to it for 8 hours at most. The server goes on trying.
- GitHub documents both requests, but not that such a login goes on when the shared one is
  renewed. [Someone tried that](https://ai-dossier.dev/docs/features/zero-trust-full-cycle/decisions/github-credentials)
  in October 2026. If it changes, a clone can fail at such a moment, and works when tried again.

## When access ends

- Every login works until it expires or until the next one exists. So the server notes which
  sandboxes got the current one. Once one of them may not have it any more, the server gets the
  next login at once, which ends the old one, also copies of it. That happens when the owner turns
  it off, and when a sandbox is deleted, its owner loses the machine, or its host is disconnected.
- Another sandbox may be using the old login at that moment. A running `git push` or `gh` command
  can then fail once, and works when tried again. Whatever asks from then on gets the next login,
  so the first command in a sandbox after its reset works. Starting sessions never causes this. Each
  sandbox can't have its own narrower login instead, because GitHub makes those for one account at a
  time.
- Disconnecting deletes everything here at once. The server then ends the app's logins at GitHub,
  and goes on trying if GitHub isn't answering. The page links to where the owner can delete the
  app itself, which only they can do. Removing a person does the same.
- Sessions go on without the login, unlike with an AI connection. Their work doesn't depend on
  it, and the login that they had doesn't work any more.
- What renews a login works once. If GitHub's answer to that gets lost, or GitHub refuses, the
  person signs in there again. The page and `git` say so.
- After the encryption key is replaced, all connections are gone here, and their owners have to
  delete the apps at GitHub.

## Consequences

- People see GitHub's pages three times in a row when they connect. Each has an app in
  their own account, called "OpenCode Swarm" and a few characters.
- The app only gets what `git` and pull requests need: contents and pull requests. Changing files
  in `.github/workflows` needs one more permission, which the person can add when they connect.
  Without it, GitHub refuses such a push and names the permission. Issues, checks and workflow
  runs aren't included, so some `gh` commands say that they aren't allowed.
- GitHub sends people back only to the address of the server where they connected. That can be
  any of its own, such as its IP address or `macmini.local`. If the address changes, for example
  with a new router, renewing goes on. But whoever has to sign in to GitHub again must first
  disconnect and connect again, and the page says so.
- If the server isn't running when they come back, GitHub's code stays in the browser's address
  bar. It works once, for an hour at most. The server itself never answers there with an error,
  but leads to `/git`, because people copy the whole address when they ask for help.
- An app only reaches accounts where it is installed. So it can't open pull requests in projects
  of others. `gh auth login` in a sandbox still works for that.
- An organization can require its owners to agree before the app reaches its repositories.
- A login or credential helper that someone sets up in a sandbox themselves comes first, and is
  never replaced.
- Commits get the name and email that the person chose, unless they set others in the sandbox.
  GitHub's private address is the suggestion.
- Programs in a sandbox find the helper under a name that everyone in the same network namespace
  sees. Each container and virtual machine has its own. On a machine that runs directly on a host,
  all people would share it, so that needs another way to tell them apart.
- The database allows one connection for each person, through an index that can go. The provider is
  a column, and `git` asks by the name of the host, so others can be added.
