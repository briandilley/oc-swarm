# Put every sandbox type behind one backend interface

The machine worker controls Docker, gVisor, QEMU, VirtualBox, VMware Fusion and
later sandbox types through one interface. Adding a type should mean writing one
backend, with no changes to the server, agent daemon or clients.

## Consequences

- Backends differ in what they can enforce. Each must report its capabilities,
  such as limits, network rules, snapshots and supported guest systems. The
  worker refuses a task whose requirements the backend can't meet.
- Every backend must pass one shared set of tests before it can be enabled.
- Design the interface against a container and a VM backend together. An
  interface shaped only by Docker is unlikely to fit VMs.
- The agent daemon never controls a backend. It asks the machine worker, which
  checks that the sandbox belongs to that user.
- A small Rust program of ours, the sandbox helper, runs in every sandbox. It
  runs commands, handles files and stops leftover processes the same way
  everywhere. A backend only creates, starts, stops and deletes sandboxes,
  applies limits and connects the worker to the helper.
- Every image needs the helper. Project code shares the sandbox with it and
  could tamper with it, so the worker treats its replies as untrusted and never
  relies on it to enforce limits, network rules or access.
- Backends start as Rust modules built into the machine worker. Once Docker and
  one VM backend have settled the interface, separate programs can supply
  backends too. Until then, a new backend needs a pull request or a custom build.
