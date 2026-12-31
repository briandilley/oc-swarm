# The worker of a Mac stays in one place

Since macOS 15, somebody has to allow each program into the local network, and most swarms are in one. macOS asks once, at the Mac's
screen. Each version of our worker had a folder of its own, so macOS took each update for a new program. It kept the new worker out and asked again.
Nobody was at the screen, and after 30 seconds the worker from before came back.

**So on a Mac, the worker's program always has the same place and the same name in its signature:**
`/Library/PrivilegedHelperTools/swarm-worker` and `swarm-worker`. macOS then remembers what somebody answered, also through updates.

## What macOS goes by

Apple only says that it recognizes a program by its signature, and recommends one with an identity from Apple. We have none yet, so
we tried it on macOS 15.6.1, in a virtual machine:

| What is new | Does macOS ask again? |
| --- | --- |
| The build and its path, as before this | Yes |
| The build and the name in its signature | Yes |
| **Only the build** | **No.** Its first seconds are without the local network |
| Nothing. The service or the Mac starts again | No |

- A refusal stays too, and macOS doesn't ask again.
- If the file is replaced while the old program runs, the old one can lose the network. So the worker stops first.
- Programs that run as root aren't asked about.
- **macOS only keeps a program out while the program's own user is signed in at the screen.** Before that, it asks nothing and lets everything through, also if
  somebody else is signed in. If the worker then tries its server while the user is just signing in, macOS can't show the question yet, and
  writes down a refusal that nobody gave. So `deploy/host` says at its end what to do if this user isn't signed in.
- What was allowed stays allowed, whoever is signed in.
- System Settings has an entry for each place and name, so older versions leave several with the name `swarm-worker`. Turning on the right one works at once,
  without a restart.

## Asked first, changed after

On a new host, and with the first update from an older version, macOS has to ask once. A small service then starts exactly the program that will
stay, as the worker's user. That only opens a connection to the server and sends nothing. It knows no key and no code. The worker from before
goes on, so no agent stops while the question waits for somebody. After ten minutes, nothing has changed.

- Its file is in `/var/run`, which macOS empties at each start, so a restart leaves nothing of it. launchd takes no service from
  `/usr/local/lib`. A small part with root's rights waits beside it and takes it away, also if
  the terminal is closed. It never uses the network.
- **We can't tell an open question from an earlier "Don't Allow".** The program hears the same in both cases, and what macOS writes down has no
  format that Apple promises. So the text says both.
- Nobody reads anything if the server isn't in the local network, or if macOS lets the program through.
- A later update can't try first, because the worker runs in the place that the new program needs. It isn't necessary either. Only if the host
  joins another swarm, the program that is already there tries the new server first.

## The place

- **Only root can change it, and every folder above it.** `/usr/local` belongs to an ordinary user on some Macs. Whoever could replace the
  program would have its access. If others can write there, an update changes nothing and says how to correct that.
- The new program comes as a new file with another name, is compared with what was downloaded, and then gets its name at once. The one from before
  stays beside it until the new one is online. So going back never takes a program from `/usr/local/lib`, where others may have changed it.
- **The other files of a version stay in its folder** in `/usr/local/lib/swarm-worker`, with a copy of its worker. The program finds the folder that has the same
  worker. So if the power goes between two steps of an update, no worker uses files of another version.

## What we decided against

- **Two places that take turns.** Every update could try first. But somebody would have to click "Allow" at two updates instead of one.
- **Apple's setting for addresses that need no permission.** It opens them to every program on the Mac, also to those that somebody refused, and
  needs a restart.
- **Running the worker, or a part of it for the network, as root.** Then macOS wouldn't ask. But the question is there so that a person decides.
- **The same UUID in each build.** macOS recognizes programs by that too. Apple says that it has to be unique.

A signature with an identity from Apple would make the name safe from imitation, because now any program may call itself `swarm-worker`. The place
keeps others out. It wouldn't make the question go away.
