# Each host sets up the image for its sandboxes

Sandboxes started from `swarm-tools`, an image that we built and published with each version. It had Git and `gh`, and agents missed everything else.
A larger one would be a download of half a gigabyte with each version. We would also hand out hundreds of other people's programs,
with their licenses and their security problems. And whoever needed one more tool had to build an image on each host.

**A machine now has an image and a script. Its host runs the script once in that image, keeps the result, and makes new sandboxes from it.** New machines
start with `debian:13` and one standard script. We publish neither an image nor a list of tools to choose from: whoever wants something else edits the script.

## How a host sets it up

- **The server only sends the wish:** the image, the script and a checksum of both with the backend. The worker does the work and says how far it is. So this also goes on
  while the server is away.
- **The checksum is the name of the result.** Machines with the same image and script share one. The network isn't part of it, so changing
  that prepares nothing again. If one of them uses the proxy, the script does too.
- **The script runs in a container of its own,** as root with the eight rights of [ADR 0071](0071-agents-are-root-in-their-containers.md), never privileged and with nothing of the host. It
  has limits for time, memory, processors and disk, and only one runs at a time.
- **It is root there also where agents may not be,** because the host's Docker or `runc` is too old for that. Those holes need Docker to start or copy
  something in a container while root is in it. Here, Docker does its part before the script starts, and saves the files once nothing runs any more. If Docker gives no clear answer before
  that, the container is thrown away. So nobody may ever add one of these while the script runs: another `exec`, a health check, copying files in, a second network device.
  One thing stays: before Docker 20.10.9, a link that the script left can have Docker change the rights of the host's files when it makes a sandbox from
  the result. Any image could do that there, and this script is the administrator's own.
- **With the proxy, the script may use the whole public internet,** but nothing in the home network. An administrator wrote it, and its result is what
  everyone gets, so a list of sites would only cost them time. The page says so.
- **The result has nothing of ours:** no address of the proxy, no settings, no logs. Our helper and the script are in a volume, which Docker leaves out when it saves the container. The
  image's own user, environment, entry point and working folder stay as they were.
- **What is known about a result is in its labels,** so it survives a new worker, and a worker that lost its list finds them again. Images that somebody makes from a result
  have the same labels. So only those whose name also fits are ours, and the worker never uses or deletes another one.
- **An image can come from a sandbox,** and Docker gives each container the labels of its image. So the containers of scripts and sandboxes get all labels of ours empty that they don't
  have themselves, and an empty one counts as none. A container that somebody starts by hand from such an image is no sandbox either: it has another name, and its label is only that of its image.
  The cleaning asks the same about one from the saved container of a script.

## When it runs again

- **After a change, new sandboxes wait.** Otherwise people would get one without the tool that an administrator just added, and wonder why. If the new script
  fails, they get the last result that worked, because a mistake in a script shouldn't stop everyone's work. The machine's page and the
  sandbox's page say so.
- **Run again keeps the result from before in use** until there is a new one. That is for newer packages, and nobody has to wait for those.
- **A script that failed isn't repeated by itself.** It would most likely fail again. Only a worker that starts again tries it once more, because it doesn't
  keep what went wrong. Until then, new sandboxes wait. What isn't the script's fault, such as an image that can't be downloaded or Docker starting again, is tried again with
  longer and longer pauses.
- **Nothing runs again by itself with time.** Sandboxes would then change without anyone having decided that.
- **Existing sandboxes stay as they are** until their owner resets them, and their image stays as long as one of them needs it, also while it sleeps.

## The standard script

- It is a plain script for Debian and Ubuntu, and not a list of choices. Everyone can read what it does, change it, or use it in a Dockerfile.
- What Debian has too old or not at all comes from its makers, with a version and a checksum in the script. So nobody gets something else than what we
  tried, and somebody has to raise the versions. [How versions come out](../releasing.md#the-standard-script-for-sandboxes) says who.
- A machine keeps the script that was saved. If a newer version of the swarm has another one, the page shows the difference. Replacing it would
  overwrite someone's work, and saying nothing would leave them with old tools.
- `/usr/local` belongs to user 1000, so that `npm install -g` and `pip install` also work in sandboxes without root. Nothing of ours that runs as root starts a program from there, and
  commands of the server and the worker look in the system's folders first.

## Programs in the home folder

Without root, agents install tools into their home folder. Commands of agents and people find them there. **Commands that the server or the worker runs for its own purposes never do,** such as
cloning, looking for unsaved work and starting agents. Otherwise anything in a sandbox could put its own `git` in the way of ours, and get the login that ours is given.

## What we didn't do

- **Publish an image and add to it on the host.** There would be two places to look for a tool, and the image would still have to be built, checked and downloaded with each version.
- **Run the script in each new sandbox.** That would take minutes each time, and fail whenever a site is down.
- **A Dockerfile instead of a script.** It needs Docker's builder, which some hosts don't have, and which knows neither our proxy nor our limits.
- **Scripts for virtual machines.** Their images are files that root prepares on the host. The guide shows how to make one from a result.
