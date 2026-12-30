// What signing in to a ChatGPT account and to a Claude plan have in common: on which computer, and
// what the person calls it.

import type { Context } from "@opencode/plugin/tui/context"

import { type Computer, computersOf } from "./computers.ts"
import { type Access, type Machine, machines, Problem } from "./server.ts"

/** What this needs from the rest of the plugin. */
export type Helpers = {
  context: Context
  ask: <T>(request: (access: Access) => Promise<T>) => Promise<T>
  patiently: <T>(answer: Promise<T>, message?: string) => Promise<T>
  tell: (title: string, message: string) => Promise<void>
  /** Where the person's AI connections are. */
  page: () => string
  /** What happens with their data at OpenAI. */
  privacy: () => string
  /** Ends with the plugin. */
  signal: AbortSignal
}

/** A computer, and one of the person's machines that leads there. */
export type Place = { name: string; machine: Machine }

const whyNot = ({ state, noAgents, unavailable }: Machine) =>
  state === "offline" ? "It is offline. You can sign in once it's back." : noAgents === undefined ? unavailable : noAgents

/** Only asks if there are several, because people sign in once for each computer. */
export async function chooseComputer({ context, ask, patiently, tell }: Helpers, title: string): Promise<Place | undefined> {
  const computers = computersOf(await patiently(ask(machines)))
  if (!computers.length) {
    await tell("No machines yet", "You can't use any machine yet. Ask an administrator to add you to one.")
    return
  }
  const leadsTo = ({ machines }: Computer<Machine>) => machines.find((machine) => !whyNot(machine))
  for (;;) {
    const chosen =
      computers.length === 1
        ? computers[0]!
        : await context.ui.dialog.select({
            title,
            placeholder: "Search machines",
            options: computers.map((computer) => ({
              title: computer.name,
              value: computer,
              ...(leadsTo(computer) ? {} : { footer: "Can't be used" }),
            })),
          })
    if (!chosen) return
    const machine = leadsTo(chosen)
    if (machine) return { name: chosen.name, machine }
    await tell(`You can't sign in on ${chosen.name} now`, whyNot(chosen.machines[0]!)!)
    if (computers.length === 1) return
  }
}

/** Has the person name a plan, until the server takes that name. Returns nothing if they changed
 * their mind. */
export async function nameIt<T>({ context, patiently }: Helpers, title: string, { name: where }: Place, first: string, add: (name: string) => Promise<T>) {
  let name: string | undefined = first
  let mistake = ""
  for (;;) {
    name = (
      await context.ui.dialog.prompt({
        title,
        description: `${mistake && `${mistake} `}You choose it by this name for your sessions, such as Work or Private. It counts for all your agents on ${where}.`,
        value: name,
      })
    )?.trim()
    if (!name) return
    try {
      return { name, added: await patiently(add(name)) }
    } catch (error) {
      // The server says so about names.
      if (!(error instanceof Problem) || error.status !== 422) throw error
      mistake = error.message
    }
  }
}
