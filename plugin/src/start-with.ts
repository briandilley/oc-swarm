// Has the person choose what a new session starts with: a repository from the list of all that they reach at GitHub,
// any other one by its address, or nothing. OpenCode's own list shows it, and asks `search` again when something that
// it read changes, so repositories come in while it is open.
//
// The list is only here, in the part that draws the terminal. No tool of agents has it.

import type { Context, DialogSelectOption } from "@opencode/plugin/tui/context"
import { createSignal } from "solid-js"

import { branchIn, nameOf, type Repository, type Typed, typedAddress } from "./address.ts"
import { aboutListed, type Branches, matching, NO_ANSWER, type Note, notesOf, ORGANIZATION, type Repositories, usedAt } from "./repositories.ts"
import type { Local } from "./repository.ts"
import { type Access, branches, Problem, repositories } from "./server.ts"
import { inLine } from "./text.ts"

export const EMPTY_FOLDER: Repository = { address: "", branch: "" }

/** What this needs from the rest of the plugin. */
export type Helpers = {
  context: Context
  ask: <T>(request: (access: Access) => Promise<T>) => Promise<T>
  patiently: <T>(answer: Promise<T>, message?: string) => Promise<T>
  tell: (title: string, message: string) => Promise<void>
  /** Where the session begins. */
  sandbox: string
  /** Leads through connecting an account at GitHub, and comes back. */
  connect: () => Promise<void>
  /** Has the person approve this device again, which then starts over with this list. */
  approve: () => Promise<void>
}

/** OpenCode compares these by what is in them, so the one that is selected stays that while others come in. */
type Choice = { is: "here" | "branch" | "empty" | "approve" | Note["helps"] } | { is: "one"; typed: Typed } | { is: "wrong"; why: string }
type Option = DialogSelectOption<Choice>
type State = { list?: Repositories; failed?: unknown }

/** Something that isn't a word to search for. */
const LIKE_AN_ADDRESS = /^([a-z+]+:\/\/|(~|\.{1,2})?\/|[a-z]:\\|\S+@\S+:|\S+\.\S+\/)/i

/** Returns nothing if the person changed their mind, or approves this device first. */
export async function chooseStart(helpers: Helpers, local: Local | undefined): Promise<Repository | undefined> {
  const { tell } = helpers
  const here = local?.repository
  for (;;) {
    const chosen = await chooseIn(helpers, here)
    if (!chosen) return
    if (chosen.is === "here") return here
    if (chosen.is === "empty") return EMPTY_FOLDER
    if (chosen.is === "approve") return void (await helpers.approve())
    if (chosen.is === "connect") await helpers.connect()
    if (chosen.is === "organization") await tell("Sign in at your organization first", ORGANIZATION)
    if (chosen.is === "wrong") await tell("That address can't be used", `It ${chosen.why}.`)
    const typed = chosen.is === "one" ? chosen.typed : chosen.is === "branch" && here ? { address: here.address } : undefined
    if (!typed) continue
    const branch = await chooseBranch(helpers, typed)
    return branch === undefined ? undefined : { address: typed.address, branch }
  }
}

function chooseIn({ context, ask, sandbox }: Helpers, here: Repository | undefined) {
  const [state, setState] = createSignal<State>({})
  void ask((access) => repositories(access, sandbox)).then(
    (list) => setState({ list }),
    (failed: unknown) => setState({ failed }),
  )
  const options: Option[] = [
    ...(here
      ? [
          { title: "This repository", value: { is: "here" as const }, description: inLine(here.address.replace("https://", "")) },
          { title: "Another branch of it", value: { is: "branch" as const } },
        ]
      : []),
    { title: "An empty folder", value: { is: "empty" } },
  ]
  const chosen = context.ui.dialog.select<Choice>({
    get title() {
      const { list, failed } = state()
      return `What should the agent start with?${list || failed ? "" : " · Loading your repositories…"}`
    },
    placeholder: "Search, or paste any address",
    options,
    search: (query, options) => optionsFor(query.trim(), options, state(), here),
  })
  context.ui.dialog.set({ size: "large" })
  return chosen
}

/** Everything that fits what someone typed. */
export function optionsFor(input: string, fixed: readonly Option[], state: State, here?: Repository): Option[] {
  const query = input.trim()
  const typed = typedAddress(query)
  // The same one can be written in several ways, and a whole address means only that one.
  const whole = "address" in typed && LIKE_AN_ADDRESS.test(query) ? nameOf(typed.address) : undefined
  const accounts = state.list?.accounts ?? []
  // That one is above them already.
  const others = (state.list?.repositories ?? []).filter(({ address }) => !here || nameOf(address) !== nameOf(here.address))
  const fitting = whole === undefined ? matching(others, query) : others.filter(({ address }) => nameOf(address) === whole)
  const found = fitting.map((one): Option => {
    const footer = usedAt(one.usedAt)
    return {
      title: inLine(one.name),
      value: { is: "one", typed: { address: one.address } },
      description: aboutListed(one, accounts),
      ...(footer && { footer }),
    }
  })
  const notes = missing(state)
  if (!query) return [...fixed, ...notes, ...found]
  const words = query.toLowerCase()
  const isHere = "address" in typed && here !== undefined && nameOf(here.address) === nameOf(typed.address)
  const first = fixed.filter(({ title, value, description }) =>
    // Another branch of it is another one to start from too.
    whole === undefined ? `${title} ${description ?? ""}`.toLowerCase().includes(words) : isHere && (value.is === "here" || value.is === "branch"),
  )
  if ("problem" in typed)
    return LIKE_AN_ADDRESS.test(query)
      ? [{ title: "This address can't be used", value: { is: "wrong", why: typed.problem }, description: `It ${typed.problem}` }]
      : [...first, ...found, ...(found.length ? [] : notes)]
  const { address, within, not } = typed
  const isListed = !within && !not && [here, ...others].some((one) => one && nameOf(one.address) === nameOf(address))
  const use: Option = {
    title: `Use ${inLine(address.replace("https://", ""))}`,
    value: { is: "one", typed },
    ...(not ? { description: `This is a ${not}, so choose its branch next` } : within && { description: inLine(within) }),
  }
  // The beginning of a name in the list looks like a whole one too.
  if (isListed) return isHere ? [...first, ...found] : [...found, ...first]
  return LIKE_AN_ADDRESS.test(query) || !found.length ? [use, ...first, ...found] : [...first, ...found, use]
}

function missing({ list, failed }: State): Option[] {
  if (failed instanceof Problem && failed.needsApproval)
    return [{ title: "Approve this device again to see your repositories", value: { is: "approve" } }]
  if (failed instanceof Problem && failed.needsUpdate)
    return [{ title: "Your server needs an update to list your repositories", value: { is: "again" }, description: NO_ANSWER.about }]
  if (failed) return [{ title: "Your repositories couldn't be loaded", value: { is: "again" }, description: NO_ANSWER.about }]
  return list ? notesOf(list).map(({ title, about, helps }) => ({ title, value: { is: helps }, description: about })) : []
}

/** Returns nothing if the person changed their mind, and an empty name for the usual branch. */
async function chooseBranch({ context, ask, patiently }: Helpers, { address, within, not }: Typed): Promise<string | undefined> {
  const isAtGitHub = new URL(address).hostname === "github.com"
  const [known, setKnown] = createSignal<Branches | "loading" | "unknown">(isAtGitHub ? "loading" : "unknown")
  const loading = isAtGitHub ? ask((access) => branches(access, address)).catch(() => undefined) : Promise.resolve(undefined)
  void loading.then((all) => setKnown(all ?? "unknown"))
  if (within) {
    const all = await patiently(loading, "Looking for this branch…")
    const branch = all && branchIn(within, all.names)
    if (branch) return branch
  }
  const chosen = context.ui.dialog.select<{ branch: string }>({
    get title() {
      const state = !isAtGitHub ? "" : known() === "loading" ? " · Loading its branches…" : known() === "unknown" ? " · There is no list of them right now" : ""
      return `${not ? `This is a ${not}. Which branch do you want?` : "Which branch?"}${state}`
    },
    placeholder: "Search, or enter any other one",
    options: [],
    search: (query) => branchesFor(query.trim() || (within ?? ""), !query.trim(), known()),
  })
  context.ui.dialog.set({ size: "large" })
  return (await chosen)?.branch
}

/** The usual one comes first, unless someone typed something. */
export function branchesFor(name: string, all: boolean, known: Branches | "loading" | "unknown"): DialogSelectOption<{ branch: string }>[] {
  const { usual, names } = typeof known === "string" ? { usual: null, names: [] as string[] } : known
  const isUsual = { title: usual ? inLine(usual) : "The repository's usual one", value: { branch: "" }, ...(usual && { description: "The usual one" }) }
  const others = names.filter((one) => one !== usual).map((branch) => ({ title: inLine(branch), value: { branch } }))
  const fits = ({ title }: { title: string }) => all || title.toLowerCase().includes(name.toLowerCase())
  const isExact = (one: { value: { branch: string } }) => (one.value.branch || usual) === name
  const fitting = [isUsual, ...others].filter(fits)
  // Enter takes the first one, so a name that is in the middle of others comes before those.
  const found = all ? fitting : [...fitting.filter(isExact), ...fitting.filter((one) => !isExact(one))]
  // Git allows no spaces in it.
  if (!name || /\s/.test(name) || name === usual || names.includes(name)) return found
  const use = { title: `Use the branch ${inLine(name)}`, value: { branch: name } }
  return all || !found.length ? [use, ...found] : [...found, use]
}
