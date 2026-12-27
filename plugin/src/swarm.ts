import type { Context } from "@opencode/plugin/tui/context"
import { hostname } from "node:os"
import { setTimeout as sleep } from "node:timers/promises"

import { type Account, forget, load, prepare, save } from "./account.ts"
import { type Machine, machines, parseAddress, Problem, progress, signOut, start, type Started } from "./server.ts"

const SYSTEMS = { linux: "Linux", windows: "Windows", macos: "macOS" }
const STATES = { online: "Online", draining: "Draining, no new work", offline: "Offline" }
const SLOW = 1_000

/** A code that waits for the person to approve it in their browser. */
type Waiting = Started & {
  server: string
  /** Whether the dialog with the code is open. */
  shown: boolean
}

export class Swarm {
  private readonly context: Context
  private readonly stopped = new AbortController()
  private waiting?: Waiting

  constructor(context: Context) {
    this.context = context
  }

  stop = () => this.stopped.abort()

  /** Shows the machines, or signs in first. */
  open = () =>
    this.explain(async () => {
      if (this.waiting) return this.showCode(this.waiting)
      const account = await load()
      await (account ? this.showMachines(account) : this.signIn())
    })

  signOut = () =>
    this.explain(async () => {
      const account = await load()
      if (!account) return this.context.ui.toast.show({ message: "This device isn't signed in to a swarm." })
      const confirmed = await this.context.ui.dialog.confirm({
        title: "Sign out of the swarm?",
        message: `This device will need a new code to use ${account.server} again.`,
        label: { confirm: "Sign out", cancel: "Cancel" },
      })
      if (!confirmed) return
      let left = false
      try {
        await signOut(account.server, account.token)
      } catch (error) {
        // It may have been signed out from somewhere else already.
        left = !(error instanceof Problem && error.status === 401)
      }
      await forget(account)
      if (!left) return this.context.ui.toast.show({ message: "Signed out of the swarm.", variant: "success" })
      await this.tell(
        "Signed out here only",
        `This device forgot its token, but couldn't reach ${account.server}. Also sign it out there, under "Where you're signed in".`,
      )
    })

  private async showMachines(account: Account) {
    let all: Machine[]
    try {
      all = await this.patiently(machines(account.server, account.token))
    } catch (error) {
      if (!(error instanceof Problem && error.status === 401)) throw error
      await forget(account)
      const again = await this.context.ui.dialog.confirm({
        title: "This device was signed out",
        message: "Someone signed it out, your password changed, or it wasn't used for 30 days. Sign in again?",
        label: { confirm: "Sign in", cancel: "Not now" },
      })
      if (again) await this.signIn(account.server)
      return
    }
    if (!all.length)
      return this.tell("No machines yet", `You're signed in as ${account.username}. Ask an administrator to add you to a machine.`)
    const chosen = await this.context.ui.dialog.select({
      title: `Machines for ${account.username}`,
      placeholder: "Search machines",
      options: all.map((machine) => ({
        title: machine.name,
        value: machine,
        description: SYSTEMS[machine.system] ?? machine.system,
        footer: STATES[machine.state] ?? machine.state,
      })),
      actions: [
        { bind: "ctrl+r", title: "Refresh", selection: "none", onTrigger: this.open },
        { bind: "ctrl+o", title: "Sign out", selection: "none", onTrigger: this.signOut },
      ],
    })
    if (!chosen) return
    await this.tell(chosen.name, chosen.unavailable ?? `${STATES[chosen.state] ?? chosen.state}. New work can start here.`)
  }

  private async signIn(server = "") {
    const { dialog } = this.context.ui
    let mistake: string | undefined
    for (;;) {
      const typed = await dialog.prompt({
        title: "Connect to your swarm",
        description: mistake ?? "Enter the address of the server.",
        placeholder: "https://swarm.example",
        value: server,
      })
      if (!typed?.trim()) return
      server = typed
      try {
        const address = parseAddress(typed)
        // Better to find out now than after the code was used.
        await prepare()
        const started = await this.patiently(start(address, hostname().replace(/\.local$/, "")))
        this.waiting = { ...started, server: address, shown: false }
        break
      } catch (error) {
        if (!(error instanceof Problem)) throw error
        mistake = error.message
      }
    }
    void this.explain(() => this.wait(this.waiting!))
    await this.showCode(this.waiting)
  }

  private async showCode(waiting: Waiting) {
    waiting.shown = true
    await this.tell(
      `Your code is ${waiting.code}`,
      `Open ${waiting.server}/device in your browser and enter the code there.\n\n` +
        "It works once, for ten minutes. You can close this and keep working. /swarm shows the code again.",
    )
    waiting.shown = false
  }

  /** Asks the server until the person has decided. */
  private async wait(waiting: Waiting) {
    const deadline = Date.now() + waiting.expiresInSeconds * 1000
    try {
      while (Date.now() < deadline) {
        await sleep(waiting.askEverySeconds * 1000, undefined, { signal: this.stopped.signal })
        const answer = await progress(waiting.server, waiting.secret).catch((error) => {
          if (error instanceof Problem && error.passes) return { state: "waiting" as const }
          throw error
        })
        if (answer.state === "waiting") continue
        this.waiting = undefined
        if (answer.state === "approved") return await this.signedIn(waiting, answer)
        if (answer.state === "refused") return await this.announce(waiting, "Refused", "You refused this device in the browser.")
        break
      }
      await this.announce(waiting, "That code is too old", "Run /swarm to get a new one.")
    } finally {
      if (this.waiting === waiting) this.waiting = undefined
    }
  }

  private async signedIn({ server, shown }: Waiting, { token, username }: { token: string; username: string }) {
    const account = { server, username, token }
    try {
      await save(account)
    } catch (error) {
      await signOut(server, token).catch(() => {})
      throw error
    }
    if (shown) return this.showMachines(account)
    // Don't get in the way of what the person does now.
    this.context.ui.toast.show({
      message: `Signed in to the swarm as ${username}. Run /swarm to see your machines.`,
      variant: "success",
    })
  }

  private async announce(waiting: Waiting, title: string, message: string) {
    if (waiting.shown) return this.tell(title, message)
    this.context.ui.toast.show({ title, message, variant: "warning" })
  }

  private tell(title: string, message: string) {
    return this.context.ui.dialog.alert({ title, message })
  }

  /** Says so if an answer takes a while. */
  private async patiently<T>(answer: Promise<T>) {
    const timer = setTimeout(() => this.context.ui.toast.show({ message: "Asking the swarm's server…" }), SLOW)
    try {
      return await answer
    } finally {
      clearTimeout(timer)
    }
  }

  /** Shows what went wrong, instead of leaving it to OpenCode. */
  private async explain(run: () => Promise<void> | void) {
    try {
      await run()
    } catch (error) {
      if (this.stopped.signal.aborted) return
      const reason = error instanceof Error ? error.message : String(error)
      await this.tell("The swarm isn't available", reason)
    }
  }
}
