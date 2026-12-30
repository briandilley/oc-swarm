// What a local agent names when it wants a remote one to work: a machine, an AI connection, a model
// and a repository. The server checks all of it again.

import { nameOf, reach } from "./remote.ts"
import { webAddress } from "./repository.ts"
import { type Choice, isChatgpt, models, Problem, type Session, type SharedAt } from "./server.ts"
import { isSharedId } from "./speaks.ts"
import { inLine } from "./text.ts"

const MOST_LISTED = 30

export const words = (value: unknown) => (typeof value === "string" ? value.trim() : "")

/** The one with a name, or the only one. Unless the agent may know all names, it hears none of them. */
export function named<T>(all: T[], name: string, nameOfOne: (one: T) => string, what: string, listed: boolean): T {
  const [only, ...more] = name ? all.filter((one) => nameOfOne(one).toLowerCase() === name.toLowerCase()) : all
  if (only && !more.length) return only
  if (!listed) throw new Problem(`Choose the ${what} by its exact name. remote_list has all names.`)
  const names = all.slice(0, MOST_LISTED).map((one) => nameOf(nameOfOne(one))).join(", ")
  if (!all.length) throw new Problem(`There is no ${what} that can be used. The person can add one on the swarm's web page.`)
  throw new Problem(`${more.length && name ? "Several have that name" : `Choose the ${what} by its name`}: ${names}.`)
}

/** The AI connection with this name that works on a machine. A plan needs a login on that computer, and only the
 * person can sign in. */
export function connectionOn({ id, name: machine }: { id: string; name: string }, all: Choice[], name: string, listed: boolean) {
  const there = all.filter(({ machines }) => !machines || machines.includes(id))
  const usable = there.filter(({ signInAt }) => !signInAt)
  const isMeant = (one: Choice) => one.name.toLowerCase() === name.toLowerCase()
  const missing = listed && !usable.some(isMeant) && there.find(isMeant)
  if (missing)
    throw new Problem(`${nameOf(missing.name)} isn't signed in on ${nameOf(machine)}. The person can sign in with ${isChatgpt(missing) ? "/swarm-chatgpt" : "/swarm-claude"}.`)
  return named(usable, name, ({ name }) => name, "AI connection", listed)
}

/** The shared MCP server with this name. If several devices have one, the device has to be named too. */
export function sharedNamed(all: SharedAt[], name: string, device: string): SharedAt {
  const same = (one: string, other: string) => one.toLowerCase() === other.toLowerCase()
  const found = all.filter((one) => same(one.name, name) && (!device || same(one.deviceName, device)))
  if (name && found.length === 1) return found[0]!
  const list = (some: SharedAt[]) => some.slice(0, MOST_LISTED).map(fromDevice).join(", ")
  if (!all.length) throw new Problem("No device of the person shares tools now. Leave shared_tools out, or have them share some with /swarm-share.")
  if (!name) throw new Problem(`Choose shared tools by their name: ${list(all)}.`)
  if (!found.length)
    throw new Problem(`The person doesn't share ${nameOf(name)}${device && ` from ${nameOf(device)}`} now. They share: ${list(all)}.`)
  if (!device && new Set(found.map((one) => one.deviceName.toLowerCase())).size === found.length)
    throw new Problem(`Several devices share ${nameOf(name)}, so name the device too: ${list(found)}.`)
  throw new Problem(`The person shares several with this name, and a plan can't tell them apart: ${list(found)}.`)
}

export const fromDevice = ({ name, deviceName }: SharedAt) => `${nameOf(name)} from ${nameOf(deviceName)}`

/** The model with this name, or the one that was used last with an AI connection. */
export async function modelFor(connection: Choice, name: string, known: Session[]) {
  const model = name || known.find(({ aiConnectionId }) => aiConnectionId === connection.id)?.model
  // People know shared models by their names, but the server wants the ID. They only work on some machines.
  if (model && (!name || !connection.machines || isSharedId(name))) return model
  const all = await reach((access) => models(access, connection.id))
  const names = all.map(({ id, name }) => (isSharedId(id) ? name : id))
  const at = names.findIndex((one) => one.toLowerCase() === name.toLowerCase())
  if (name && at >= 0) return all[at]!.id
  // Not all models of other connections are in their list.
  if (name && !all.some(({ id }) => isSharedId(id))) return name
  throw new Problem(`Name a model. This AI connection has: ${names.slice(0, MOST_LISTED).map(inLine).join(", ") || "none that it lists"}.`)
}

export function repositoryOf(input: Record<string, unknown>) {
  if (!words(input.repository)) return
  const read = webAddress(words(input.repository))
  if ("problem" in read) throw new Problem(`That repository can't be used, because its address ${read.problem}.`)
  return { repository: read.address, branch: words(input.branch) }
}
