// What signing in to a ChatGPT account and to a Claude plan have in common: on which computer, and
// what the person calls it.

import type { Context } from "@opencode/plugin/tui/context"

import { type Computer, computersOf, computersWithout, inList, type Login, type PlanOf } from "./computers.ts"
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
export type Place = { name: string; machine: { id: string } }

/** A computer where a plan has a login or could have one. Without a machine, `why` says why the
 * person can't sign in there. */
export type Spot<One> = { name: string; login?: One; machine?: { id: string }; why?: string }

const whyNot = ({ state, noAgents, unavailable }: Machine) =>
  state === "offline" ? "It is offline. You can sign in once it's back." : noAgents === undefined ? unavailable : noAgents

const leadsTo = ({ machines }: Computer<Machine>) => machines.find((machine) => !whyNot(machine))

export const namesOf = ({ machines }: Pick<Login, "machines">) => inList(machines.map(({ name }) => name)) || "a computer that you can't use any more"

/** Everywhere that a plan is or could be, first where it has a login. */
export function spotsOf<One extends Login>(plan: PlanOf<One>, computers: Computer<Machine>[]): Spot<One>[] {
  const lost = "You can't use any machine on this computer any more."
  return [
    ...plan.logins.map((login) => ({ name: namesOf(login), login, machine: login.machines[0], why: login.machines.length ? undefined : lost })),
    ...computersWithout(plan, computers).map((computer) => ({ name: computer.name, machine: leadsTo(computer), why: whyNot(computer.machines[0]!) ?? undefined })),
  ]
}

/** Such as "Signed in on Linux tower. Not on Mac mini". */
export function whereabouts(spots: Spot<Login>[]) {
  const [there, others] = [true, false].map((is) => spots.filter(({ login }) => Boolean(login?.signedIn) === is).map(({ name }) => name))
  if (!there!.length) return `Not signed in on ${inList(others!)}`
  return `Signed in on ${inList(there!)}${others!.length ? `. Not on ${inList(others!)}` : ""}`
}

/** Has the person choose one of their computers for a plan that they have. */
export async function chooseSpot<One extends Login>(
  { context, tell }: Helpers,
  plan: PlanOf<One>,
  spots: Spot<One>[],
  stateOf: (login: One) => string,
): Promise<Spot<One> | undefined> {
  for (;;) {
    const chosen =
      spots.length === 1
        ? spots[0]!
        : await context.ui.dialog.select({
            title: plan.name,
            placeholder: "Search machines",
            options: spots.map((spot) => {
              const { name, login, machine } = spot
              const isOpen = !login || stateOf(login) === "Not signed in"
              return { title: isOpen ? `Sign in on ${name}` : name, value: spot, footer: login ? stateOf(login) : machine ? undefined : "Can't be used" }
            }),
          })
    if (!chosen || chosen.login || chosen.machine) return chosen
    await tell(`You can't sign in on ${chosen.name} now`, chosen.why ?? "")
    if (spots.length === 1) return
  }
}

/** Only asks if there are several, because people sign in once for each computer. Also says which others they
 * can sign in on. */
export async function chooseComputer({ context, ask, patiently, tell }: Helpers, title: string): Promise<(Place & { others: Place[] }) | undefined> {
  const computers = computersOf(await patiently(ask(machines)))
  if (!computers.length) {
    await tell("No machines yet", "You can't use any machine yet. Ask an administrator to add you to one.")
    return
  }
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
    if (machine) return { name: chosen.name, machine, others: othersThan(chosen, computers) }
    await tell(`You can't sign in on ${chosen.name} now`, whyNot(chosen.machines[0]!)!)
    if (computers.length === 1) return
  }
}

/** Older servers take only one login for each plan. They also don't say which machines share a computer. */
const othersThan = (chosen: Computer<Machine>, computers: Computer<Machine>[]): Place[] =>
  computers.flatMap((one) => {
    const machine = one === chosen || !one.machines.every(({ computer }) => computer) ? undefined : leadsTo(one)
    return machine ? [{ name: one.name, machine }] : []
  })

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
