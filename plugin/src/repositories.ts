// The list of all repositories that someone's accounts at GitHub reach, and what to say about it. The server's web
// pages use this file too, so that both say the same.

import { nameOf } from "./address.ts"
import { inLine } from "./text.ts"

export type Listed = {
  name: string
  address: string
  /** Missing if no account of theirs reaches it, such as one at another host. */
  private: boolean | null
  /** The one that people get if they name none. */
  branch: string | null
  changedAt: string | null
  /** When they last started a session from it. */
  usedAt: string | null
  /** The IDs of the accounts that reach it. */
  accounts: string[]
}
export type Account = {
  id: string
  account: string
  /** Whether the sandbox where the session begins may use it. */
  allowed: boolean
  problem: "signedOut" | "unclear" | null
  /** How many of its repositories aren't in the list. */
  more: number
  /** Organizations that let this login in only after people signed in there. */
  refusing: { names: string[]; unnamed: number }
}
/** Those that they used last come first, and then the newest changes. */
export type Repositories = { repositories: Listed[]; accounts: Account[] }
export type Branches = { usual: string | null; names: string[]; more: boolean }
/** What someone reads before a session begins with a repository. */
export type Checked = {
  chosen: string | null
  accounts: { id: string; account: string }[]
  /** Why it won't work, as far as the server knows now. */
  problem: string | null
  /** What they have to know themselves. */
  hint: string | null
}

const DAY = 24 * 60 * 60 * 1000

/** Those that have everything that someone typed, the best ones first. */
export function matching<T extends { name: string; address: string }>(all: T[], typed: string): T[] {
  const words = typed.toLowerCase().split(/\s+/).filter(Boolean)
  if (!words.length) return all
  // Someone may also paste the address of one that is in the list.
  const name = nameOf(typed.trim()).toLowerCase()
  const rank = (one: T) => {
    const text = one.name.toLowerCase()
    if (text === name) return 0
    if (!words.every((word) => text.includes(word))) return
    return text.startsWith(words[0]!) || text.slice(text.lastIndexOf("/") + 1).startsWith(words[0]!) ? 1 : 2
  }
  const ranked = all.flatMap((one) => {
    const at = rank(one)
    return at === undefined ? [] : [{ one, at }]
  })
  return ranked.sort((one, other) => one.at - other.at).map(({ one }) => one)
}

/** Such as "Private · riley-work". The account only matters to those who have several. */
export function aboutListed(one: Listed, accounts: Account[]) {
  const theirs = accounts.filter(({ id }) => one.accounts.includes(id))
  return [
    one.private && "Private",
    accounts.length > 1 && theirs.map(({ account }) => inLine(account)).join(", "),
    theirs.length > 0 && !theirs.some(({ allowed }) => allowed) && "Not turned on for this sandbox",
  ]
    .filter(Boolean)
    .join(" · ")
}

export function usedAt(at: string | null, now = Date.now()) {
  if (!at) return
  // By the person's calendar, not by hours.
  const day = (time: number) => new Date(time).setHours(0, 0, 0, 0)
  const days = Math.round((day(now) - day(Date.parse(at))) / DAY)
  if (Number.isNaN(days)) return
  if (days < 1) return "Used today"
  if (days < 2) return "Used yesterday"
  return `Used ${days} days ago`
}

/** Something that is missing in the list, and what helps. */
export type Note = {
  title: string
  about: string
  /** Connects an account, says how to sign in at an organization, or asks again. */
  helps: "connect" | "organization" | "again"
}

export const NO_ANSWER: Note = {
  title: "GitHub isn't answering, so your repositories aren't here",
  // OpenCode cuts off what is longer than a line of its list.
  about: "Paste an address",
  helps: "again",
}

/** Why repositories aren't in the list. */
export function notesOf({ accounts }: Repositories): Note[] {
  if (!accounts.length)
    return [{ title: "Connect GitHub to see your repositories", about: "Also private ones", helps: "connect" }]
  if (accounts.every(({ problem }) => problem === "unclear")) return [NO_ANSWER]
  return accounts.flatMap(({ account, problem, more, refusing }): Note[] => {
    const name = inLine(account)
    if (problem === "signedOut")
      return [{ title: `The login of ${name} ended`, about: "Connect it again to see its repositories", helps: "connect" }]
    if (problem) return [{ title: `The repositories of ${name} aren't here`, about: "GitHub didn't answer in time", helps: "again" }]
    const wants = (who: string) => ({ title: `${who} you to sign in there first`, about: `To see what ${name} reaches there`, helps: "organization" as const })
    const { names, unnamed } = refusing
    return [
      ...names.map((one) => wants(`${inLine(one)} wants`)),
      ...(unnamed ? [wants(unnamed === 1 ? "One of your organizations wants" : `${unnamed} of your organizations want`)] : []),
      ...(more
        ? [{ title: `About ${more.toLocaleString("en")} more of ${name} aren't in this list`, about: "Paste the address of one", helps: "again" as const }]
        : []),
    ]
  })
}

/** How to get into organizations with a sign-in of their own. */
export const ORGANIZATION =
  "Open github.com/orgs/NAME/sso with the name of the organization, sign in there, and connect your account again. " +
  "Its owners may also have to allow GitHub CLI first."
