# One program carries the scripts of its version

Installing a server or a host needed Git and a copy of the source. Nobody who only wants to use the swarm should need either. So there is
one program, `oc-swarm`, for Linux and macOS. A copy of the source still works in the same way, for people who change it.

**The program carries the scripts of `deploy/` and runs them.** It doesn't do their work itself. They have been tried against power cuts, full
disks and failed updates, and people who have a copy of the source use the same ones. The program decides which version of them runs, and
where the keys are.

## Where things are

- The scripts of each version are in a folder of their own. They get there all at once. Before each use, the program compares its own with what it
  carries, and repairs them. It doesn't carry those of older versions, so it recognizes them by the version and commit that they name. Whoever could
  change them can change the program's folder anyway, with the keys in it.
- The keys, settings and backups are beside these folders. So an update doesn't touch them, and an older version can go on with them.
- A server's image says which version it is. After a failed update, the older image is back, and the program uses the scripts that belong to it,
  although it is newer itself. Nothing else has to remember which one counts.
- The server belongs to the person who started it, and a host to root, as with a copy of the source.

## Which version a host gets

A host gets the version of its server and never a newer one, because the server may not understand that. Strangers may not see a server's version,
because it tells them which mistakes it still has. So the program can't just ask.

- **A host that has joined** heard it from the server in its `Welcome`, and the worker wrote it down.
- **A computer that joins** has a code from an administrator. The worker connects as it does to join, only to a server with the right fingerprint
  or certificate, and sends the code with the protocol version 0. That only asks. The server looks whether the code would work, says its version,
  and leaves the code as it is. To a wrong, used or expired code it says what it says to anyone who joins with one, and not its version.

If the program has another version than the server, it gets the program of that version, checks it, and has it do the work. The code goes from one to
the other through standard input, so nobody has to type it twice, and other programs can't see it.

Nothing fits a server that somebody built from source, and one from before this can't say its version. Then the program stops and says what to do.
A worker that has joined and is from before it wrote that down gets the version of the program, and goes back by itself if the server refuses it.

**The image `swarm-tools`** can be someone's own, so nothing may replace it by its name alone, or by what it says about itself. An image that somebody
made from ours says the same. The script takes the checksum from the tag of the version that the image names, and compares that image with the one here.
For that, the program gets the tag of an older version from GitHub. If it can't find out, the image stays.

## Which version a server gets

The version that its data had last. `oc-swarm remove` deletes the images and can leave the data, and a newer server would change that without a
backup. So the scripts write the version down beside the data, and `oc-swarm server` gets the program of that version. Only `oc-swarm update` brings
a server to another version. If that version is from before there was a program, the scripts of this one start it, with the checksums of its tag.

## Taking over a copy of the source

`adopt` never leaves two that look after one server, or none. The scripts of the copy work until all keys are copied and checked. Then one change of a
file, `deploy/common.sh`, has every script there stop with a message, whatever its version is, and from then on the program is in charge. It
starts the server with its own copy of the keys, and only then deletes those in the copy. A note says where it was, so the same command goes on
after a power cut.

A server that has more than the program's version isn't taken over, because the next update would lose that.

## Who vouches for what

A version's tag has the checksum of each download ([ADR 0066](0066-a-versions-tag-says-what-its-downloads-are.md)). The program has the same lines
built in, because it is built after everything else. So whoever has the right program gets the right server and worker.

| Someone who | Can they give people another program? |
| --- | --- |
| Changes a download on its way, or runs a mirror of the files or images | No. The checksum is wrong |
| Runs the address in `SWARM_RELEASES_FROM` | Yes. It says which checksums are right, so it is trusted like GitHub |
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
