# Other OpenCode versions are built beside the server, without a network

OpenCode publishes releases more often than the swarm does. An administrator can try one that the swarm
wasn't tested with. Then someone has to build the agent daemon with it and find out whether it works, and
both run code that nobody here has looked at.

**That happens in a container beside the server, `builder`.** It belongs to every installation and waits
until an administrator tries a version, so nobody needs a terminal for it. The server never unpacks or
runs any of it.

## Assume that the version is bad

| It could try to | What stops it |
| --- | --- |
| Reach the internet, the home network or the database | The container has no network. Its one socket leads to the server |
| Take something | There is no secret in it, and nothing of any person |
| Change the program that hosts get | The program is handed in before anything of the new version runs, and only once |
| Get more packages, or other ones | The server only gives what it has approved, and nothing after the program |
| Leave something for the next version | Only memory can be written to, and the container starts anew after each version |
| Stay, and pretend to be the next builder | It can't get into the first process, and everything ends with that. Until then, the server takes no other builder |
| Use up the server's computer | Limits for memory, processors and processes. An hour at most |
| **Say that it passed its own check** | **Nothing.** It runs in the check, so it can lie about it |

The last row is a risk that the administrator accepts. A version like that would have to come from OpenCode's own
release. Then one host tries it first, and a daemon on a host has no network, no Docker and no root there.

**The server can't tell the next builder from something that the last version left running.** Both are the same user, and
both can read everything in the image. But only the first process has the connection that brought the job. So the
server says when a job is over, and waits until that connection is gone. If the first process never ends, nothing can be tried until someone
restarts the container, and the server's log says so. A server that was itself restarted doesn't know the old
connection. There, the first process ends as soon as it notices that the old server is gone, and it does nothing that could keep it from
noticing for long.

**The same user runs the check and the builder,** because a container without rights can't change users. Linux
lets a process look into others of its user, and change them. So nobody may read the builder's Node program, only
run it, and then Linux keeps others out. The signal that opens Node's debugger is turned off too.
`crates/server/src/builder/tests/hostile.test.mjs` does what a bad version would. It fails without either of the two.

## Which packages count

- Only releases, from npm's registry, and only what npm signed or the swarm was tested with.
- **OpenCode's own packages have to prove that its release built them.** npm's signature only says that
  someone published a package. The proof names the repository and the workflow. It doesn't matter which
  branch it was, because whoever can change that workflow on a branch can publish anyway.
- The tools that build are exactly the tested ones, and each starts by its own path.
- npm's keys and those for the proofs come with the swarm. If they change, nothing can be tried until the
  swarm is updated. Fetching them would let whoever changes a package on its way change them too.
- npm's registry learns the server's address and the version. The server only asks it when an administrator
  wants that: once, or once a day after someone turned it on.

## What counts as working

The check has seven parts, and the page names the one that failed. **If only parts about Claude or
ChatGPT plans fail, an administrator can still use the version,** after a warning that names them. Everything else that
fails refuses it. Administrators can't see who uses a plan, so the page says to ask people first.

- A version that failed is never saved as a program, so no route can give it to a host.
- A program that was built here is marked as not tested. It never takes the place of the tested one that
  people go back to.
- If the registry doesn't answer, or either side ends in the middle, that says nothing about the version.
  Nothing is kept of it, and it can be tried again.
- The check uses stand-ins for AI services. Whether the real ones accept a new version only shows with real work.

## Considered

- **Building on a host.** A host could change the program before others get it. The server's computer is
  trusted already.
- **Starting a container only when it is needed.** Something would need Docker's socket for that, and
  whoever has it is root on that computer.
- **Leaving the builder running between versions.** Then a mistake in cleaning up would be enough to
  mix two of them.
- **Having Anthropic's package in the image.** The tests need it, and we did that while every installation built its own
  image. Its license doesn't allow passing it on, so an image that others download can't have it. Now the server gives
  it to the builder with the other packages, from npm. It only takes the one with the checksum that it knows.

## Consequences

- Each installation has one more image, with about 200 MB. While it waits, the container needs about 40 MB of memory.
- Trying a version downloads its packages, which takes about five minutes in all. OpenCode 2.6.4 needed 2.3 GB of memory
  meanwhile, and the container gets 4 GB at most.
- With a limit of 2 GB, 2.6.4 still passed. With 1 GB, the memory runs out during the build. If a part fails for that reason, the
  builder ends without a result, so a good version isn't refused on a small computer. A bad version can pretend that
  its memory ran out, and then it only stays untried.
- If the server's whole computer runs out of memory meanwhile, Linux ends something in the builder first, and not the server or
  the database.
- The builder and the server have to be of the same version. `./deploy/start` and `./deploy/upgrade` build and change both
  together. If the builder doesn't start, everything else works.
- The check of the proofs uses inner parts of npm. If they change, the image can't be built, so nobody gets a builder that doesn't check.
