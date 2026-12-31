# A version's tag says what its downloads are

Until now, each server and each host built itself from source. That takes minutes and gigabytes. Now GitHub's computers build a
version once, and everyone else downloads it. So something has to prove that what arrives is what was built from the source that people
have. It has to work on a plain Linux computer, without GitHub's program `gh` and without a login.

**The tag of a version has a line for each download, with its SHA-256.** `./deploy/start`, `./deploy/upgrade` and `./deploy/host` read
these lines from the copy of the repository that they are in:

```
download server amd64 sha256:3f9a… 41234567
```

They fetch an image by exactly that checksum, and Docker compares each part of it. They compare the hosts' program themselves, before they unpack it.
If something is different, they say so and change nothing. They never build instead without being asked, because
then nobody would notice.

Whoever runs `./deploy/start` already runs whatever the tag leads to. So trusting the same tag for the downloads trusts nobody
new on the way. It is also in the copy already, so nothing has to be fetched to check something else.

## Who could change what

| Someone who | Can they give people another program? |
| --- | --- |
| Changes something on its way, or runs a mirror | No. The checksum is wrong |
| Can write images into the registry, such as with a stolen token | No. The scripts never look for a name there, only for a checksum. They could delete images, and then nothing can be downloaded |
| Can change the files of a release | No. The checksums in the tag count, and not those beside the files |
| Can move a tag of the repository | Not in a copy that has it: `./update` stops and says so. **Yes in a new copy,** as with the source before. GitHub's immutable releases prevent it for published versions |
| Can publish a version, such as with a maintainer's account | **Yes,** as before. The source and the tag would both be theirs |
| Changes what GitHub's computers build, such as a package that we use or an action | **Yes, and that is new in one way:** before, each computer fetched the packages itself. Now one bad build reaches everyone, and the source looks right |

For the last row: the job that builds may write nowhere. Another one puts the images into the registry, and runs nothing from any package. All
actions and the builder are pinned to a checksum.

**GitHub's attestations are an extra** for people who want to look themselves. `gh attestation verify` proves that a file was built by our workflow, and
from which commit. That notices a version whose lines someone wrote by hand. It doesn't notice a bad package in the build.
The name of an image, such as `server:0.1.0`, is for both kinds of processors and has a checksum of its own. It is only made while the version is
published, so another job proves that one right after.

## Considered

- **Checking attestations in the scripts.** This needs `gh` or `cosign`, and `gh` wants a login. Whoever needs that would skip it, or we
  would have to download a checker first, and check that.
- **A file with checksums at the release.** Then whoever can change the files can change the checksums too.
- **A key of our own.** We would have to keep it safe, and people would have to get its other half from the same repository.
- **Checksums in a file of the source.** The files are built from the commit, so it can't have their checksums.
- **Building the same bytes everywhere,** so that anyone can compare. It would be the best proof. Alpine's and Debian's packages change
  from day to day, so it needs much more than this.

## Consequences

- The publishing workflow builds first, and makes the tag last. If it ends in between, it has to go on with the same files.
- A tag is there for a moment before its files are public. The scripts ask for `oc-swarm-downloads.txt` at the release first, and say that
  the version may not be out completely yet.
- The scripts download only if the copy runs the same as a version. Guides, the website and whatever else nobody runs come out without one, so a copy
  that has only those newer gets the downloads of the version before. Images are then compared with the commit of the tag. With other
  changes, they build, and say why.
  `--build` always builds.
- `main` and `develop` get a commit before its version is out, by half an hour or more. Whoever cloned in between would build everything.
  So for a new server or host, `./deploy/start` and `./deploy/host` first bring a copy that nobody has touched back to the newest version that
  is out. We decided against a longer command in the guides, because people copy the short one from anywhere, and nobody knows that they cloned
  at a bad moment. A script that changes its own copy is unusual, so it leaves everything alone if it isn't sure. Once there is a server,
  its copy only changes with `./update` and `./deploy/upgrade`. `./deploy/download` does the same in a copy that has no server of its own.
- Images keep the names that they had when they were built here. So everything else in `deploy/` works the same for both, also going back.
- Files that someone carries to a computer without the internet come together with the copy of the repository. Whoever could change them there
  could change the scripts too. The checksums beside the images only find damage.
- Anthropic's package may not be passed on, so no image has it. See [ADR 0062](0062-other-opencode-versions-are-built-beside-the-server.md).
- Whatever else is in the images and in the hosts' program may be passed on, mostly together with the text of its license. So each has a
  file `licenses.txt`. `deploy/licenses/` makes it from what was really built in, and stops the build at a license that nobody has read yet.
  For the programs of Alpine and Debian, which are partly under the GPL, it names each exact version and where its source is. We don't
  offer that source ourselves.
- `./check-ready-made` tries all of this with a registry and files of its own. It does that in a second Docker, because this computer may have a
  real server and a real host, with the same names.
- Hosts on a Mac still build from source.
