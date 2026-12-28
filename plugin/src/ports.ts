// `/swarm-ports`: brings ports of the person's sandboxes to this computer, and shows those that are
// open. Nothing opens before the person saw who can use it.

import type { Context, DialogSelectOption } from "@opencode/plugin/tui/context"

import { type Forwarded, Forwards, HERE, listening } from "./forward.ts"
import { type Access, isThisComputer, type Machine, machines, Problem } from "./server.ts"
import { inLine } from "./text.ts"

type Around = Omit<ConstructorParameters<typeof Forwards>[0], "tell"> & {
  context: Context
  left: AbortSignal
  /** Signs in first if necessary, and says what went wrong. */
  signedIn: (run: () => Promise<void>) => Promise<void>
  ask: <T>(request: (access: Access) => Promise<T>) => Promise<T>
  patiently: <T>(answer: Promise<T>) => Promise<T>
  /** The sandbox of the remote session that the person looks at, if any. */
  sandboxHere: () => Promise<{ id: string; name: string } | undefined>
}

export class Ports {
  private readonly around: Around
  private readonly forwards: Forwards
  /** What people call their sandboxes, by ID. */
  private readonly names = new Map<string, string>()

  constructor(around: Around) {
    this.around = around
    this.forwards = new Forwards({
      ...around,
      tell: (title, message) => around.context.ui.toast.show({ title, message, variant: "warning", duration: 8_000 }),
    })
    around.left.addEventListener("abort", this.closeAll)
  }

  /** For OpenCode's list of commands. */
  get command() {
    return {
      id: "oc-swarm.ports",
      title: "Open ports of your sandboxes here",
      description: "Use a remote development server or database on this computer",
      group: "Swarm",
      palette: true as const,
      slash: { name: "swarm-ports" },
      run: () => this.around.signedIn(() => this.show()),
    }
  }

  closeAll = () => this.forwards.closeAll()

  private async show() {
    const { ask, patiently, sandboxHere } = this.around
    const all = (await patiently(ask(machines))).flatMap(placesOn)
    for (const { id, name } of all) this.names.set(id, name)
    const here = await patiently(sandboxHere())
    // It can be the person's own sandbox, which has its name already.
    if (here && !all.some(({ id }) => id === here.id)) this.names.set(here.id, here.name)
    const sandbox = here?.id ?? (await this.choosePlace(all))
    const port = sandbox && (await this.choosePort(sandbox))
    if (!port) return
    const open = this.openAt(sandbox, port)
    return open ? this.manage(open) : this.open(sandbox, port)
  }

  private async choosePlace(all: ReturnType<typeof placesOn>) {
    if (!all.length && !this.forwards.now().length)
      return this.tell("No sandboxes yet", "Run /swarm first and set up a machine. You get a sandbox there, and can open its ports.")
    const options = all.map(({ id, name, state }) => ({
      title: name,
      value: id,
      footer: state === "offline" ? "Offline" : "",
      category: "Machines",
    }))
    return this.choose("Where does the program run?", "Search machines", options)
  }

  private async choosePort(sandbox: string) {
    const { ask, patiently } = this.around
    const title = "Which port should open here?"
    const category = `In ${this.nameOf(sandbox)}`
    let found: Awaited<ReturnType<typeof listening>>
    try {
      found = await patiently(ask((access) => listening(access, sandbox)))
    } catch (error) {
      if (!(error instanceof Problem) || error.status === 401) throw error
      if (!this.forwards.now().length) return this.tell("No ports to show", error.message)
      // Those that are open can still be closed.
      return this.choose(title, "Search ports", [{ title: error.message, value: 0, category, disabled: true }])
    }
    const port = await this.choose(title, "Search ports", [
      ...found.ports
        .filter(({ number }) => !this.openAt(sandbox, number))
        .map(({ number, command }) => ({ title: String(number), value: number, description: inLine(command), category })),
      {
        title: "Another port",
        value: 0,
        description: found.more ? "There are more than fit here" : "Also if nothing listens there yet",
        category,
      },
    ])
    return port === 0 ? this.typePort() : port
  }

  /** Shows what is open above everything else that can be chosen. */
  private async choose<T>(title: string, placeholder: string, options: DialogSelectOption<T>[]): Promise<T | undefined> {
    type Row = { open: Forwarded } | { other: T }
    const chosen = await this.around.context.ui.dialog.select<Row>({
      title,
      placeholder,
      options: [
        ...this.forwards.now().map((open) => ({
          title: open.address,
          value: { open },
          // Both don't fit.
          description: open.problem || `Port ${open.port} of ${this.nameOf(open.sandbox)}`,
          footer: open.problem ? "" : "Open",
          category: "Open on this computer",
        })),
        ...options.map((one) => ({ ...one, value: { other: one.value } })),
      ],
    })
    if (chosen && "open" in chosen) return void (await this.manage(chosen.open))
    return chosen?.other
  }

  private async typePort() {
    let mistake = ""
    for (;;) {
      const typed = await this.around.context.ui.dialog.prompt({
        title: "Which port?",
        description: `${mistake}Enter its number in the sandbox.`,
        placeholder: "3000",
      })
      if (!typed?.trim()) return
      const port = Number(typed)
      if (Number.isInteger(port) && port > 0 && port < 65_536) return port
      mistake = "Ports have numbers from 1 to 65535. "
    }
  }

  private async open(sandbox: string, port: number) {
    const { context, load, patiently } = this.around
    const server = (await load())?.server ?? ""
    const sure = await context.ui.dialog.confirm({
      title: `Open port ${port} here?`,
      message: [
        `It is in ${this.nameOf(sandbox)}.`,
        `While OpenCode is open, every program and every person on this computer can reach whatever listens there, at ${HERE}. ` +
          "Others in your network can't.",
        "It all goes through the swarm's server, so whoever runs that could read along.",
        ...(isThisComputer(server)
          ? ["The swarm runs on this computer too. Use another browser for this port, because its page could replace your sign-in to the swarm."]
          : []),
      ].join("\n\n"),
      label: { confirm: "Open port", cancel: "Cancel" },
    })
    if (!sure) return
    try {
      const { address, local } = await patiently(this.forwards.open(sandbox, port))
      const other = local === port ? "" : `Something here uses ${port} already, so it got another number. `
      context.ui.toast.show({
        title: `Port ${port} is at ${address}`,
        message: `${other}Run /swarm-ports to copy the address or close it.`,
        variant: "success",
        duration: 8_000,
      })
    } catch (error) {
      if (!(error instanceof Problem) || error.status === 401) throw error
      await this.tell(`Port ${port} didn't open`, error.message)
    }
  }

  private async manage({ id, address, port, sandbox }: Forwarded) {
    const { renderer, ui } = this.around.context
    const { dialog, toast } = ui
    const category = `Port ${port} of ${this.nameOf(sandbox)}`
    const what = await dialog.select({
      title: address,
      options: [
        { title: "Copy the address", value: "copy", category },
        { title: "Close it", value: "close", description: "Cuts everything that uses it", category },
      ],
    })
    if (what === "close") {
      this.forwards.close(id)
      toast.show({ message: `${address} is closed.`, variant: "success" })
    } else if (what === "copy") {
      if (renderer.copyToClipboardOSC52(address)) toast.show({ message: `Copied ${address}`, variant: "success" })
      else await this.tell("Your terminal can't copy this", `Copy it yourself:\n\n${address}`)
    }
  }

  private openAt = (sandbox: string, port: number) =>
    this.forwards.now().find((one) => one.sandbox === sandbox && one.port === port)

  private nameOf = (sandbox: string) => this.names.get(sandbox) ?? "a sandbox"

  private async tell(title: string, message: string): Promise<undefined> {
    await this.around.context.ui.dialog.alert({ title, message })
  }
}

/** Someone with more than one sandbox on a machine needs to tell them apart. */
const placesOn = (machine: Machine) =>
  machine.personal.map(({ id, name }) => ({
    id,
    name: machine.personal.length > 1 && name ? `${machine.name}, ${name}` : machine.name,
    state: machine.state,
  }))
