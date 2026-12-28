// Runs tools of the person's own MCP servers for their remote agents, while OpenCode is open.
// This only ever asks the swarm's server whether there is something to do, so the computer
// opens no port. The person chose each MCP server here, and `share.ts` asks them.

import { createHash, randomUUID } from "node:crypto"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import type { Account } from "./account.ts"
import { isAllowed } from "./allowed.ts"
import { type Configured, folderOf, isWeb, type Local, longEnough, markOf, playwright, secretsOf, type Web, without } from "./configured.ts"
import { Pace, type Link } from "./link.ts"
import { Copy, Failure, type Result, type Tool } from "./mcp.ts"
import {
  type Access,
  giveBack,
  HAS_ADDRESSES,
  type Order,
  orders,
  type Part,
  Problem,
  type Returned,
  share,
  type SharedServer,
  stopSharing,
  versionAt,
} from "./server.ts"
import { type SignIn, SignIns } from "./signins.ts"
import { inLine } from "./text.ts"
import { type Credentials, WebCopy } from "./web.ts"

/** An MCP server that the person shares from this computer. Has nothing of its settings. */
export type Choice = {
  id: string
  name: string
  /** The scheme, host and port, if it is at a web address. The rest may have a key in it. */
  address?: string
  /** The folder where it starts, which the person saw. */
  directory: string
  /** Recognizes the settings that the person saw. */
  mark: string
  salt: string
  /** Playwright gets an empty profile for each session, unless they chose their own. */
  emptyProfile: boolean
  /** Whether the person signed in there. That is in a file of its own. */
  signsIn?: boolean
  tools: Tool[]
  /** Belongs to this sign-in. After another one, nothing is shared until they choose again. */
  account: string
}
export type Kept = {
  choices: Choice[]
  /** What the person allowed on this device with an earlier plugin. Newer answers are in a file. */
  allowed: string[]
}
export type Keep = readonly [Readonly<Kept>, (change: (kept: Kept) => void) => Promise<void>]

/** In milliseconds, like all times here. Tests have shorter ones. */
const LIMITS = {
  copies: 4,
  /** A copy that no agent used for this long ends. */
  quiet: 10 * 60_000,
  /** The server gives up on the calls of a device that is away longer. */
  away: 30_000,
}
const LOOK = 1_000
/** For OpenCode's settings, which may change at any time. */
const LOOK_AT_SETTINGS = 5_000
const SOON = 500
const LONGEST_LOOK = 5_000
const LONGEST_WAIT = 15_000
/** The server's limits. */
const LONGEST_TEXT = 100_000
/** Of what an MCP server says when it refuses something. */
const LONGEST_REASON = 2_000
const MOST_IMAGES = 4
const LARGEST_IMAGES = 6 * 1024 * 1024
const IMAGES = ["image/png", "image/jpeg", "image/webp", "image/gif"]

const NOT_SHARED = "This isn't shared any more. Nothing happened."
const CHANGED = "The settings of this MCP server changed on the device, so it isn't shared any more. Nothing happened."

/** What an agent uses, wherever the MCP server is. */
type Connection = Pick<Copy, "tools" | "use" | "end" | "ended">
type Used = {
  choice: Choice
  copy: Promise<Connection>
  /** Ends it, also while it starts. */
  stop: AbortController
  calls: number
  since: number
}
type Outside = {
  keep: Keep
  link: Link
  load: () => Promise<Account | undefined>
  /** Whether there surely is no account, and not only none that can be read right now. */
  isSignedOut: () => Promise<boolean>
  /** What OpenCode's settings have here. */
  configured: () => Promise<Configured[]>
  request: <T>(account: Account, ask: (access: Access) => Promise<T>) => Promise<T>
  /** Tells the person why something isn't shared. */
  tell: (name: string, why: string) => void
  /** For sign-ins and what the person allowed, if not the usual one. */
  folder?: string
}

export const accountOf = ({ token }: Account) => createHash("sha256").update(`shares ${token}`).digest("hex")

export class Sharing {
  /** Only one OpenCode of a computer shares, and the server knows it by this. */
  private readonly window = randomUUID()
  private readonly outside: Outside
  private readonly limits: typeof LIMITS
  /** What the server knows, and everything that it was told for that. */
  private now: Choice[] = []
  private known = ""
  private account: Account | undefined
  /** By session and MCP server. */
  private readonly copies = new Map<string, Used>()
  private readonly calls = new Map<string, { key: string; stop: AbortController }>()
  private readonly told = new Set<string>()
  /** The person's sign-ins to what they share. */
  readonly signIns: SignIns
  /** For which account the sign-ins of others were ended. Empty while the device is signed out. */
  private endedFor: string | undefined
  private heardAt = 0
  private settings: { at: number; choices: string; found: Choice[] } = { at: 0, choices: "", found: [] }

  constructor(outside: Outside, limits: Partial<typeof LIMITS> = {}) {
    this.outside = outside
    this.limits = { ...LIMITS, ...limits }
    this.signIns = new SignIns((id) => {
      const { name } = outside.keep[0].choices.find((one) => one.id === id) ?? {}
      if (name) this.tellOnce(`sign in ${id}`, `Sign in to “${inLine(name)}” again`, "Your remote agents can't use it until then.")
    }, outside.folder)
  }

  /** Whether this OpenCode shares it right now. */
  isShared = (id: string) => this.now.some((one) => one.id === id)

  /** What the person chose, for this sign-in. */
  choices(account: Account): Choice[] {
    const theirs = this.outside.keep[0].choices.filter((one) => one.account === accountOf(account))
    // A copy, because another OpenCode can change them at any time.
    return JSON.parse(JSON.stringify(theirs))
  }

  /** Forgets those from earlier sign-ins. */
  async add(choice: Choice) {
    const stays = (one: Choice) => one.account === choice.account && one.name !== choice.name
    const gone = this.outside.keep[0].choices.filter((one) => !stays(one)).map(({ id }) => id)
    await this.change((kept) => void (kept.choices = [...kept.choices.filter(stays), choice]))
    for (const id of gone) await this.signIns.end(id)
  }

  /** Ends what runs here at once. Another OpenCode notices within about a second. */
  async remove(id: string) {
    this.now = this.now.filter((one) => one.id !== id)
    this.endCopies((one) => one.choice.id === id)
    await this.change((kept) => void (kept.choices = kept.choices.filter((one) => one.id !== id)))
    await this.signIns.end(id)
  }

  /** The person signed in again to one that they share. */
  async signedIn(id: string, signIn: SignIn) {
    await this.signIns.save(id, signIn)
    this.told.delete(`sign in ${id}`)
  }

  private change = (change: (kept: Kept) => void) => this.outside.keep[1](change)

  /** Shares until OpenCode closes. */
  async run(left: AbortSignal) {
    left.addEventListener("abort", () => this.close())
    await Promise.all([this.announce(left), this.work(left)])
  }

  private close() {
    this.endCopies(() => true)
    const { account } = this
    // Otherwise the server finds out later by itself.
    if (account && this.now.length) void this.outside.request(account, (access) => stopSharing(access, this.window)).catch(() => {})
  }

  /** Keeps the server up to date about what is shared. */
  private async announce(left: AbortSignal) {
    const pace = new Pace(this.outside.link, LOOK, LONGEST_LOOK)
    let worked = true
    let tried = false
    while (!left.aborted) {
      await pace.rest(worked, left)
      if (left.aborted) return
      worked = true
      this.endQuiet()
      const account = await this.outside.load()
      const choices = account ? await this.unchanged(account) : []
      const other = account?.token !== this.account?.token
      this.endCopies((one) => other || !choices.some(({ id }) => id === one.choice.id))
      if (other) this.now = []
      const now = account ? accountOf(account) : (await this.outside.isSignedOut()) ? "" : undefined
      if (now !== undefined && now !== this.endedFor) {
        // Also what stayed when OpenCode closed too early, or was closed while the device was signed out.
        this.endedFor = now
        const shared = account ? this.choices(account).map(({ id }) => id) : []
        await this.signIns.endOthers(now, shared).catch(() => {})
      }
      this.account = account
      // Most people share nothing, and the server doesn't have to hear that.
      if (!account || (!choices.length && !tried)) continue
      // Its first answer tells how new it is. Until then, those with an address wait.
      const names = (versionAt(account.server) ?? 0) >= HAS_ADDRESSES
      const known = choices.filter(({ address }) => names || !address)
      const servers = known.map(({ id, name, address, tools }): SharedServer => ({ id, name, ...(address ? { address } : {}), tools }))
      const what = JSON.stringify([account.token, servers])
      if (what === this.known) continue
      tried = true
      try {
        await this.outside.request(account, (access) => share(access, this.window, servers))
        this.heardAt = Date.now()
        this.now = known
        this.known = what
        if (known.length < choices.length && (versionAt(account.server) ?? 0) < HAS_ADDRESSES)
          this.tellOnce(account.server, "Some MCP servers aren't shared", NO_ADDRESSES)
      } catch (error) {
        const { status, message } = error instanceof Problem ? error : { status: 0, message: "" }
        // Another OpenCode shares. This one takes over once that closes.
        worked = !(status === 0 || status >= 500 || (status === 409 && choices.length))
        if (!worked) continue
        this.now = []
        this.known = what
        // The rest of the plugin says so if this device was signed out.
        if (status !== 401 && status !== 409) this.tellOnce(what, "Your MCP servers aren't shared", status === 404 ? TOO_OLD : message)
      }
    }
  }

  /** The choices that are still what the person saw. A project can have another MCP server with
   * the same name, and nobody chose that one. */
  private async unchanged(account: Account) {
    const choices = this.choices(account)
    if (!choices.length) return []
    const { settings } = this
    const key = JSON.stringify(choices)
    if (key === settings.choices && Date.now() - settings.at < LOOK_AT_SETTINGS) return settings.found
    const all = await this.outside.configured().catch(() => undefined)
    // OpenCode doesn't answer. Nothing starts before it does.
    if (!all) return settings.found.filter(({ id }) => choices.some((one) => one.id === id))
    const found = choices.filter((choice) => {
      const { is } = all.find(({ name }) => name === choice.name) ?? {}
      if (is && markOf(is, choice.salt) === choice.mark) return true
      if (is) this.tellOnce(choice.id, `“${choice.name}” isn't shared here`, "It has other settings than when you chose it.")
      return false
    })
    this.settings = { at: Date.now(), choices: key, found }
    return found
  }

  private tellOnce(what: string, title: string, why: string) {
    if (this.told.has(what)) return
    this.told.add(what)
    this.outside.tell(title, why)
  }

  /** Asks for calls, and runs them. */
  private async work(left: AbortSignal) {
    const pace = new Pace(this.outside.link, 0, LONGEST_WAIT)
    let worked = true
    while (!left.aborted) {
      await pace.rest(worked, left)
      const { account } = this
      if (!account || !this.now.length) {
        await sleep(SOON, undefined, { signal: left }).catch(() => {})
        continue
      }
      try {
        const next = await this.outside.request(account, (access) => {
          const signal = access.renewed ? AbortSignal.any([left, access.renewed]) : left
          return orders(access, this.window, [...this.calls.keys()], signal)
        })
        worked = true
        this.heardAt = Date.now()
        for (const id of next.cancel) this.cancel(id)
        for (const order of next.calls) void this.answer(account, order)
      } catch (error) {
        worked = false
        const status = error instanceof Problem ? error.status : 0
        // The server restarted, or another OpenCode took over. Say again what is shared.
        if (status === 404 || status === 401) {
          this.now = []
          if (status === 404) this.known = ""
          for (const id of [...this.calls.keys()]) this.cancel(id)
        }
        // Nobody waits for these any more.
        if (Date.now() - this.heardAt > this.limits.away) for (const id of [...this.calls.keys()]) this.cancel(id)
      }
    }
  }

  /** Ends the copy too, because a tool may not listen. */
  private cancel(id: string) {
    const call = this.calls.get(id)
    if (!call) return
    this.calls.delete(id)
    call.stop.abort()
    this.endCopies((_, key) => key === call.key)
  }

  private async answer(account: Account, order: Order) {
    const { id } = order
    const key = `${order.session}/${order.server}`
    const stop = new AbortController()
    this.calls.set(id, { key, stop })
    const returned = await this.use(order, key, stop.signal).catch((error) => {
      const why = error instanceof Failure ? error.message : "The device had a problem with this."
      return problem(why)
    })
    await this.handOver(account, id, returned, stop.signal)
    this.calls.delete(id)
  }

  private async handOver(account: Account, id: string, returned: Returned, stop: AbortSignal) {
    const pace = new Pace(this.outside.link, 0, LONGEST_WAIT)
    // The server takes only one result for each call, so doing this again is harmless.
    while (!stop.aborted) {
      try {
        return await this.outside.request(account, (access) => giveBack(access, id, returned, stop))
      } catch (error) {
        if (!(error instanceof Problem)) return
        if (error.passes) await pace.rest(false, stop)
        // Nobody waits for it any more.
        else if (error.status === 404 || error.status === 401) return
        else {
          if (returned.failed) return
          returned = problem(`This happened, but the swarm can't pass on what it returned. ${error.message}`)
        }
      }
    }
  }

  private async use(order: Order, key: string, stop: AbortSignal): Promise<Returned> {
    const choice = this.now.find(({ id }) => id === order.server)
    if (!choice?.tools.some(({ name }) => name === order.tool)) return problem(NOT_SHARED)
    // Whoever has only the token, on another computer, can't say that this happened here.
    const { keep, folder } = this.outside
    if (order.onDevice && !keep[0].allowed.includes(order.question) && !(await isAllowed(order.question, folder)))
      return problem("This device doesn't know that the person allowed this. Nothing happened.")
    const is = await this.settingsOf(choice)
    if (!is) return problem(CHANGED)
    if (stop.aborted) return problem(NOT_SHARED)
    const used = this.copyFor(key, choice, is)
    used.calls += 1
    // Looked up afterwards, because a sign-in may have been renewed meanwhile.
    const clean = <T>(value: T) => without(this.secretsOf(choice, is), value)
    try {
      const copy = await used.copy
      return returnedBy(clean(await copy.use(order.tool, order.input, stop)))
    } catch (error) {
      // Shortened last, so that no half of a secret stays.
      if (error instanceof Failure) throw new Failure(clean(error.message).slice(0, LONGEST_REASON).toWellFormed())
      throw error
    } finally {
      used.calls -= 1
      used.since = Date.now()
    }
  }

  private secretsOf = ({ id }: Choice, is: Local | Web) => longEnough([...secretsOf(is), ...this.signIns.secretsOf(id)])

  /** Right before it starts, because the settings may have changed a moment ago. */
  private async settingsOf(choice: Choice) {
    const all = await this.outside.configured().catch(() => [])
    const { is } = all.find(({ name }) => name === choice.name) ?? {}
    return is && markOf(is, choice.salt) === choice.mark ? is : undefined
  }

  /** Each session has its own, so that one can't see what another does. */
  private copyFor(key: string, choice: Choice, is: Local | Web) {
    const before = this.copies.get(key)
    if (before) return before
    if (this.copies.size >= this.limits.copies) {
      const idle = [...this.copies].filter(([, one]) => !one.calls).sort(([, a], [, b]) => a.since - b.since)
      const [oldest] = idle[0] ?? []
      if (!oldest) throw new Failure("Other sessions use too many tools on this device right now. Nothing happened. Try again later.")
      this.endCopies((_, one) => one === oldest)
    }
    const stop = new AbortController()
    const start = async () => {
      const credentials = choice.signsIn && isWeb(is) ? this.signIns.credentials(choice.id, is.url) : undefined
      const copy = await connect(choice, is, stop.signal, credentials)
      const over = () => copy.end()
      stop.signal.addEventListener("abort", over)
      try {
        // What the person allowed was for the tools that they know.
        const listed = await copy.tools(stop.signal)
        const tools = without(this.secretsOf(choice, is), listed)
        if (JSON.stringify(tools) !== JSON.stringify(choice.tools)) {
          await this.change((kept) => {
            const known = kept.choices.find(({ id }) => id === choice.id)
            if (known) known.tools = tools
          })
          throw new Failure("The tools of this MCP server changed. Nothing happened. Look at them again before you try again.")
        }
      } catch (error) {
        copy.end()
        throw error
      }
      void copy.ended.then(() => this.copies.get(key) === used && this.copies.delete(key))
      return copy
    }
    const used: Used = { choice, copy: start(), stop, calls: 0, since: Date.now() }
    this.copies.set(key, used)
    used.copy.catch(() => this.copies.get(key) === used && this.copies.delete(key))
    return used
  }

  private endCopies(which: (used: Used, key: string) => boolean) {
    for (const [key, used] of [...this.copies]) {
      if (!which(used, key)) continue
      this.copies.delete(key)
      used.stop.abort()
    }
  }

  private endQuiet() {
    this.endCopies((one) => !one.calls && Date.now() - one.since > this.limits.quiet)
  }
}

const TOO_OLD = "The swarm's server is too old for that. Ask its administrator to update it."
/** It would ask people without saying where a tool works. */
export const NO_ADDRESSES = "The swarm's server is too old for MCP servers at a web address. Ask its administrator to update it."

type How = Pick<Choice, "directory" | "emptyProfile">

/** Gets one ready as the person chose it. */
export const connect = (how: How, is: Local | Web, left: AbortSignal, credentials?: Credentials): Promise<Connection> =>
  isWeb(is) ? WebCopy.start(is, left, credentials) : startCopy(how, is, left)

async function startCopy({ directory, emptyProfile }: How, local: Local, left: AbortSignal) {
  const { command, environment } = local
  const known = emptyProfile ? playwright(local) : undefined
  // It may read the files where it starts, and a browser can send those anywhere.
  const own = known?.anywhere ? await mkdtemp(join(tmpdir(), "oc-swarm-")) : undefined
  const clean = () => (own ? rm(own, { recursive: true, force: true, maxRetries: 5 }).catch(() => {}) : undefined)
  const isolated = known && !known.isolated ? [...command, "--isolated"] : command
  try {
    if (emptyProfile && !known) throw new Failure(CHANGED)
    const copy = await Copy.start({ command: isolated, environment, directory: own ?? folderOf(local, directory) }, left)
    void copy.ended.then(clean)
    return copy
  } catch (error) {
    await clean()
    throw error
  }
}

const problem = (text: string): Returned => ({ failed: true, content: [{ type: "text", text }] })

/** Only what agents can use, as far as it fits. */
export function returnedBy({ content, isError, structuredContent }: Result): Returned {
  const parts: Part[] = []
  let [length, images, size] = [0, 0, 0]
  const say = (given: string) => {
    // The server refuses halves of characters.
    const text = given.toWellFormed()
    const room = LONGEST_TEXT - 100 - length
    if (room <= 0) return
    // Some characters are two here and one for the server, so this is never too long.
    const fits = text.length <= room ? text : `${text.slice(0, room).toWellFormed()}\n[The rest is too long.]`
    length += fits.length
    parts.push({ type: "text", text: fits })
  }
  const all = Array.isArray(content) ? content : []
  for (const part of all) {
    const { type, text, data, mimeType, uri, resource } = part ?? {}
    if (type === "text" && typeof text === "string") say(text)
    else if (type === "image" && typeof data === "string") {
      const fits = images < MOST_IMAGES && size + data.length <= LARGEST_IMAGES
      if (fits && IMAGES.includes(mimeType) && /^[A-Za-z0-9+/]*=*$/.test(data)) {
        images += 1
        size += data.length
        parts.push({ type: "image", mime: mimeType, data })
      } else say("[A picture that is too large, or of a type that agents can't see.]")
    } else if (type === "resource" && typeof resource?.text === "string") say(resource.text)
    else if (type === "resource_link" && typeof uri === "string") say(uri)
    else say("[Something that agents can't use.]")
  }
  if (!all.length && structuredContent !== undefined) say(JSON.stringify(structuredContent) ?? "")
  return { failed: isError === true, content: parts }
}
