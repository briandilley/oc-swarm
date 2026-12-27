# Compare changes with a copy in the daemon

Before an agent does anything, its daemon copies the files in the sandbox's workspace to
its own disk. The changes that the owner reviews are the differences from that copy. The
agent's commands run in the sandbox, so they can't alter the copy to hide something.

OpenCode's snapshots don't work for remote sandboxes, and its Git comparison needs Git in
the image and trusts the repository, which the agent can rewrite.

## Consequences

- It works for any image, and for an empty folder as well as a cloned repository. The
  clone has to be there before the first prompt.
- The copy leaves out what `.gitignore` leaves out, and Git's own folder. The page says how
  many files that are. Files from the start are always compared, even if they are ignored
  later.
- Files over 512 KB are listed without their contents. The page shows up to 300 files, and
  counts the rest. A workspace with more than 100,000 files can't be compared.
- Each session takes disk space on the host for its copy, up to 256 MB.
- The daemon and the sandbox have to run to see changes. Looking starts the daemon, but
  not a stopped sandbox.
