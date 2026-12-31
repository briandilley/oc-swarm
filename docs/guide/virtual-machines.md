# Virtual machines

On a Linux host, sandboxes can also be small virtual machines. Each has its own Linux,
which keeps project code further away from the host than a container does. The host's
processor has to support virtualization, which some computers have turned off in their
firmware settings. On Debian and Ubuntu, install QEMU and make an image:

```sh
sudo apt install qemu-system-x86 qemu-utils e2fsprogs
sudo /usr/local/lib/swarm-worker/swarm-worker prepare-image
```

On an ARM computer, install `qemu-system-arm` instead of `qemu-system-x86`. The second
command downloads Alpine Linux, checks it, and makes an image of about 30 MB. Then choose
QEMU and the image on the machine's settings page. If something is missing, the page says
what to do.

You can run the worker without root if its user is in the `kvm` group. Use the same
user for every command.

When the worker ends, its virtual machines first save their files, and it waits for them.
That takes a moment, or up to ten minutes with a slow disk. If a service manager runs the
worker, let it wait that long. For systemd, that is `TimeoutStopSec=11min`.

If project code broke out of a virtual machine and took over QEMU, the worker still keeps it
away from the host's network, from Docker and from other programs. To keep it away from files too,
the host needs Linux 5.13 or newer with Landlock, or has to allow user namespaces. Most do.
If yours has neither, the machine's settings page says so.

## With the tools of a machine

Alpine has few tools, and no Git, which agents need to start from a repository. To get the tools
that containers have, let the host [set up an image](hosts.md#the-image-and-its-script) for a machine
with containers first. If you don't have one, add it, and give nobody access. Once its page says
**Ready**, this shows the name of the result on the host:

```sh
docker images 'swarm-setup-*'
```

Put that name into the first line, such as `swarm-setup-0f3a…:9c41…`:

```sh
docker create --name tools swarm-setup-0f3a…:9c41…
docker export tools | gzip > tools.tar.gz
docker rm tools
sudo /usr/local/lib/swarm-worker/swarm-worker prepare-image --name tools --files tools.tar.gz
```

Then choose the image `tools` for the machine with virtual machines. For newer tools, do the same
again. This works with any other image too, but settings from its Dockerfile, such as `ENV`, aren't
included. In a virtual machine, agents aren't root, so they can't install system packages. `npm install -g`,
`pip install` and the like work.

## What else to know

Agents still need Docker on the host, because they run in a container of their own. Without
it, the machine's page says so, and nobody can start a session there. The
commands and files of their sessions stay in the virtual machine. When the worker
restarts, so do its virtual machines. Their files stay.
