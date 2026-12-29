# An agent on a Mac runs under a profile of macOS

Each person's agent daemon usually runs in a container without a network, and only reaches the AI services that its owner
connected. Macs for iPhone apps should work without Docker. Then the
daemon needs an account of its own, as a sandbox does ([ADR 0067](0067-accounts-on-a-mac-stay-with-one-person.md)). But an
account has the whole network of the Mac.

**So our helper starts everything in a daemon's account with `sandbox-exec`, a tool of macOS.** Its profile closes the
network, except for one port on this Mac, where the helper passes connections on to the worker. The worker decides about each
destination, as for a container. If the profile can't be applied, or doesn't do what it should, the daemon doesn't start, and
its owner reads why.

**No Mac offers this yet.** The program that makes accounts still refuses to work for a worker.

## Where a daemon runs

- In a container, if its host can run some. That is as before.
- Otherwise in an account, once an administrator has turned on sandboxes that run directly on the Mac.
- It stays where it is, because its conversations are there. If its place doesn't work any more, its owner reads that.
- The program with root rights remembers whether an account is for a sandbox or for an agent. It only uses one again for the same person
  and the same purpose, and tells the helper which one it is. The worker can't say something else later.
- A daemon takes one of the accounts that the administrator allows.
- Only on Macs. On Linux, a daemon still needs a container.

## The profile

`crates/helper/src/confined/daemon.sb` is for the daemon and all that it starts, such as Claude Code.

- **No network,** also not to other ports of the same Mac, by UDP, or to ask for the address of a name. Listening isn't possible either.
- **No services of macOS,** because some connect for whoever asks, or start programs that have no profile. This also closes the one that knows the
  names of accounts, so the daemon tells OpenCode its own.
- **No signals to anything outside,** such as the helper.
- **Its own sockets** in its home folder work, because the server's requests come through one.
- Nothing in there can take the profile off or get another one. Programs with root rights don't start, such as `ps`, `crontab` and `at`.
- **Nothing in the home folder that others read later:** `Library`, `.ssh`, and `.forward`. launchd, `sshd` and the mail service could start something from there
  without the profile. This means all of `Library`, because a folder or a link with another name could take its place.
  Another spelling doesn't help. The disk finds `.ssh` under `.SSH` and `.ßh` too, but so do the rules. We tried 469 ways that work without
  the profile, on macOS 15.6 and 26.6, and the helper tries one at each start.

**Signing in to Claude Code needs a wider one.** `claude auth login` ends if it can't listen on a port, and has no option without that. macOS has no
rule for listening only on this Mac: `localhost` also allows every address. So somebody on the network could connect to a program that
listens there. That is why only signing in gets this, for as long as it runs. It can't read the daemon's conversations and other keys. It can't
move their folder either, because then no rule would fit any more. But it can still read the logins
of the person's other Claude plans.

## What could start something later

A program that the daemon has started by something else would have no profile. We tried to do that from inside, with both profiles: a line for `cron`, `at`, `launchctl`
(`submit`, `bootstrap`, `load`, `asuser`), `open`, `osascript`, `shortcuts`, `sudo`, `ssh` to the same Mac, the mail service, and attaching to a program outside. All were
refused, or still had the profile. For some, the reason is only that they can't ask a service of macOS.

The other way is a file that the helper, the worker or the program with root rights uses later:

- **The helper has no profile.** It starts programs in only two places, both with one. Files such as `.zshenv` or Git's settings are only read by those.
- **The daemon can replace Node and its own program.** The worker makes sure before each start that both are its own. They would only run with the profile anyway.
- **It can't change the helper.** That belongs to root, in a folder of root.

## Who may use the proxy's port

Every account on the Mac can open it. We don't use a password, because programs would have it in their environment. Instead, the
helper asks macOS for each connection which account opened it, and closes those of others. A sandbox so never uses what its
owner's agent may reach.

## What we tried

As an ordinary user, with stand-ins for AI services and nobody's login, on macOS 15.6.1 with Apple silicon and 26.6.2 with an Intel
processor:

- The ways out above, each first without the profile to see that it works. With it, only the proxy was left.

Only on the first of them:

- Our real helper, worker and daemon, with OpenCode and Node 24. An agent wrote a file in its owner's sandbox.
- The real Claude Code 2.1.301. A program that it had started in its shell didn't get out either. It only asked for
  `api.anthropic.com`.
- Signing in with the wider profile, up to the question for the code.

**With two real accounts,** which the program with root rights had made, also on the first Mac. A copy of it with other paths started our helper, worker and
daemon in one of them:

- The other account could open the proxy's port, but the helper passed nothing on.
- It couldn't read the daemon's home folder or open its socket.
- A sandbox of the same person didn't get the daemon's account.

**From the web page to the answer,** on the first Mac, with the real server and worker and without Docker. Only the accounts, which were folders of one
ordinary user, and the AI service were stand-ins. An administrator turned it on, set up a machine and started a session. The agent
ran a command in its sandbox and answered. Another session then used a newer connection. `web/tests/mac.spec.ts` does that on each Mac.

**Not tried:** the profile's rules for mail and `sshd` against the real services. We only tried that a daemon can't write their files.

## Agents and sandboxes get an answer each

An agent needs this profile, and a sandbox doesn't have one. So one can be ready for a Mac before the other. The program for accounts says for each whether
it may run, the worker passes that on, and the server and pages only offer what has a yes. **Right now, both have a no.** If only one answer
comes, from an older program or worker, neither may run there.

An agent always works in a sandbox. So a Mac without Docker needs both. With Docker, agents run in containers anyway, and could work in
sandboxes directly on the Mac.

## What isn't as good as in a container

- **Apple calls `sandbox-exec` deprecated.** Chrome and Anthropic's own [sandbox-runtime](https://github.com/anthropic-experimental/sandbox-runtime)
  use what is behind it, so it probably stays for a while. The helper tries the most important ways out at each start of a daemon, also after an
  update of macOS. Without it, no agent runs directly on a Mac.
- **Nothing limits memory.** Only Node's own part has a limit, which is half of what the daemon should have. Claude Code can take as
  much as it wants.
- **Command lines can be read by every account.** So keys, prompts and paths of files with logins are never in those of a daemon or of Claude
  Code. Tests look for them.
- **OpenCode's log says `watcher callback failed` with `EMFILE`.** It isn't about too many open files, so a higher limit changes nothing. Node
  watches folders with a service of macOS, `com.apple.FSEvents`. The profile doesn't allow that, and then Node always gives this error. We don't allow it, because
  that service also tells about files of others. An agent doesn't miss anything: OpenCode only watches the folders of its own settings like that, and those never change while a
  daemon runs. The files of a project are in the sandbox, and an agent reads them there each time.
- The server's newer programs for agents are first tried in a container without a network. Without Docker, a Mac doesn't take them, and its agents go on with the one that
  came with its worker.

## What we decided against

- **Only setting the proxy's variables.** A daemon follows them, but Claude Code runs programs that don't have to.
- **The packet filter of macOS** can tell accounts apart. But its rules belong to the whole Mac and need root rights, and a VPN or an administrator may
  replace them.
- **A network extension** needs a signed app, and somebody who allows it at the screen.
- **The profile around the helper itself.** macOS then refuses the second one for signing in.
