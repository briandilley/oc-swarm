# One program carries the scripts of its version

Installing a server or a host needed Git and a copy of the source. Nobody who only wants to use the swarm should need either. So there is
one program, `oc-swarm`, for Linux and macOS. A copy of the source still works in the same way, for people who change it.

**The program carries the scripts of `deploy/` and runs them.** It doesn't do their work itself. They have been tried against power cuts, full
disks and failed updates, and people who have a copy of the source use the same ones. The program decides which version of them runs, and
where the keys are.

## Where things are

- The scripts of each version are in a folder of their own. They get there all at once, and are compared with what the program carries before each
  use.
- The keys, settings and backups are beside these folders. So an update doesn't touch them, and an older version can go on with them.
- A server's image says which version it is. After a failed update, the older image is back, and the program uses the scripts that belong to it,
  although it is newer itself. Nothing else has to remember which one counts.
- The server belongs to the person who started it, and a host to root, as with a copy of the source.

## Who vouches for what

A version's tag has the checksum of each download ([ADR 0066](0066-a-versions-tag-says-what-its-downloads-are.md)). The program has the same lines
built in, because it is built after everything else. So whoever has the right program gets the right server and worker.

| Someone who | Can they give people another program? |
| --- | --- |
| Changes a download on its way, or runs a mirror | No. The checksum is wrong |
| Can write into the registry, or into the files of a release | No, for whoever has the program already |
| Can move a tag, or publish a version | **Yes,** for new installations and updates. GitHub's immutable releases prevent it for versions that are out |

**This is less than a copy from Git has in one case.** `./update` keeps all tags, and stops if one of them has changed. The program only
remembers its own version, so it can't notice that an older or newer one is different now than it was yesterday.

## Considered

- **Writing the steps again in Rust.** It would be a second way to do everything, and only one of them would be tried by most people.
- **A script instead of a program.** It could carry the others too. But replacing itself while it runs, comparing files and reading answers of
  GitHub are easy to get wrong in a shell, and Windows has none.
- **A key of our own.** ADR 0066 says why not.
- **Building without a copy of the source.** The program would have to download the source and trust it in the same way, only slower. Whoever
  wants to build gets a copy.

## Consequences

- A script names no other script in its messages, but asks `common.sh` for the right command. With the program, that is one of its own.
- What a script needs has to be in the list of `crates/program/src/scripts.rs`. A test compares it with the folder.
- A program that someone built themselves has no lines about downloads. It says so, and downloads nothing.
- What differs between systems is in `crates/program/src/system.rs`, because Windows comes later.
