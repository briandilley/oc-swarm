# Run it from a copy of the source

This is for people who change the swarm themselves, who want to build it on their own computer, or who have a computer without the internet.
Everyone else uses [the program `oc-swarm`](setup.md), which needs no Git and is easier to update. Both run the same scripts.

If you have a server from such a copy and want the program instead, [`oc-swarm adopt`](#change-to-the-program) takes it over with all its data.

## Which command does what

Run these in the copy. The other guides show the commands on the left:

| With the program | In a copy of the source |
| --- | --- |
| `oc-swarm server` | `./deploy/start` |
| `oc-swarm update` on the server | `./deploy/upgrade /path/to/folder` |
| `oc-swarm host` with the command from the host's page | `./deploy/host` with the same. The page shows it under **From a copy of the source** |
| `oc-swarm update` on a host | `./update`, and then `./deploy/host` |
| `oc-swarm settings NAME=value` | The line `NAME=value` in `deploy/.env` |
| `oc-swarm backup`, `restore` and `sign-in-link` | `./deploy/backup`, `./deploy/restore` and `./deploy/sign-in-link` |
| `oc-swarm remove` | `./deploy/remove` |
| `oc-swarm host --remove` | `./deploy/host --remove` |
| `oc-swarm status` | `docker compose -p oc-swarm ps` |

The keys are in `deploy/secrets`, and belong to whoever started the server first. If that was with `sudo`, use `sudo` for the others too.
`./deploy/backup` and `./deploy/upgrade` need a folder, or the setting `SWARM_BACKUP_FOLDER`. A path in `deploy/.env` that doesn't begin with `/`
counts from the folder `deploy`.

## Start a server and add hosts

You need Docker with Compose, and Git:

```sh
git clone https://github.com/briandilley/oc-swarm.git
cd oc-swarm
./deploy/start
```

On a host, get the source in the same way. Then run the command that the host's page shows under **From a copy of the source**.

## Update

On the server:

```sh
./deploy/upgrade /path/to/folder
```

This gets the newest version of what your copy [follows](#stable-versions-or-betas), makes a backup and changes the server to it. If anything
fails, the old version goes on with everything it had, and the source goes back to it too.

Then, on each host, get the version that the server shows, and run `./deploy/host` without anything:

```sh
./update 0.1.0-beta.2
./deploy/host
```

If you changed files of the swarm yourself, the upgrade stops before it changes anything. `./deploy/upgrade --without-update
/path/to/folder` builds what you have. If your copy is from before `./update` existed, run `git pull` once before the first upgrade.

If it says `error: cannot open .git/FETCH_HEAD: Permission denied` and "The newest version can't be fetched", someone used `sudo` with an
older version, and some files of your copy belong to root. Run `sudo ./update` once. That gives them back to you, and after that,
`./update` and `./deploy/upgrade` work without `sudo`.

### Stable versions or betas

| Command | You get | Its branch |
| --- | --- | --- |
| `./update stable` | Versions that passed all tests, also those with virtual machines. You have this after `git clone` | `main` |
| `./update beta` | New things first. Each beta passed the quick tests only | `develop` |

After that, `./update` alone gets the newest version of it, and `git status` says which branch you are on. Until the first stable version is
out, you get everything on `main` as it is. If you have a beta and choose stable versions, you keep it until a stable version has everything
that is in it.

`./update` asks GitHub which versions are out. If GitHub doesn't answer, it changes nothing, and you can run it again later.

**If `./update` says that a version was changed, stop there.** A real version never changes, so someone may have taken over the project.
Ask the maintainers before you get a new copy, because a new copy can't notice it.

### Which version is this copy?

`./version` says it. `0.1.0-beta.2+3.af79cc89` means three commits after `0.1.0-beta.2`, and `0.0.0+af79cc89` is a commit from before the
first version. A copy with only newer guides is still `0.1.0-beta.2`.

## Build it yourself

`./deploy/start --build` builds the server from the source in your copy, instead of downloading it. `./deploy/upgrade`, `./deploy/restore` and
`./deploy/host` know `--build` too. For the server, it takes some minutes, and needs about 8 GB where Docker keeps its files.

On a host, Docker builds the worker, and `swarm-tools` if there is none. That needs 6 GB of free space, and Docker's part for building, which
Docker's own packages have. With those of Debian or Ubuntu, also install `docker-buildx`. It took 7 minutes on a computer with 4 processors
and 4 GB of memory, and can take much longer on a small one.

This also happens by itself if your copy has changes that are in no published version, for example your own. Newer guides alone don't count.
Each script says which of the two it does, and why.

**In a new copy,** the newest changes may not be a finished version yet. For a new server or host, `./deploy/start` and `./deploy/host` then take
the newest version that is out, and say so. With `--build`, they build what is there. They never do this if you changed something in the copy, if
it belongs to another user, such as with `sudo` in your own, or once there is a server.

## Without the internet

On a computer with the internet and Docker, get the repository, and download everything into it:

```sh
git clone https://github.com/briandilley/oc-swarm.git
cd oc-swarm
./deploy/download
```

In a new copy, this also takes [the newest version that is out](#build-it-yourself). It gets everything for the kind of processor that this
computer has. For another one, add `--for amd64` (Intel and AMD) or `--for arm64`.

Copy the whole folder `oc-swarm` to the other computer, for example with a USB drive of 4 GB or more. There, use `./deploy/start` and
`./deploy/host` as usual. They find the files in `deploy/downloads` and say so.

**Hosts also need an image for their sandboxes.** The usual one comes from the internet, and so does what its script installs. So prepare one on a
computer with the internet, Docker and the same kind of processor as the host, with what your agents need:

```sh
docker build -t team-tools - <<'END'
FROM debian:stable
RUN apt-get update && apt-get install -y git ca-certificates curl python3 ripgrep
END
docker save -o team-tools.tar team-tools
```

Copy the file to each host, and run `docker load -i team-tools.tar` there. Then choose the image `team-tools` in the machine's settings, without a
script. Do the same again when you want newer tools.

**To update,** do the same with a new folder. Then, on the server and on each host, in the copy that is there already:

```sh
git remote set-url origin /path/to/the/new/oc-swarm
cp -r /path/to/the/new/oc-swarm/deploy/downloads deploy/
```

After that, [update](#update) as usual. You can delete the older folders in `deploy/downloads`.

## Change to the program

On the server's computer, [install the program](setup.md#1-install-the-server) as the user whom the copy belongs to, and run this:

```sh
oc-swarm adopt
```

It finds the copy by itself, checks first whether everything fits, and starts the server again, which takes some seconds. The server keeps its
people, hosts, sessions, settings, keys and address. If something ends it in the middle, run it again. Then run `oc-swarm update`, which brings
the server to the version of the program, or a newer one.

A host needs nothing of this. Install the program there, and `oc-swarm update` looks after its worker from then on.

- **The copy stays,** but its scripts only say that the program looks after the server now. If something runs them by itself, such as a backup at
  night, have it run `oc-swarm backup` instead.
- **If files of your own are in that copy,** such as a certificate, it says so. Don't delete those.
- **To go on with work on the source** in that copy, run `git checkout deploy/common.sh`.
- **If the copy or its keys belong to root,** it says how to give them to yourself.
- **If the server has changes of your own,** it isn't taken over, because an update would lose them.
