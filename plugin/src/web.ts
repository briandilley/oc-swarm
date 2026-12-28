// Uses an MCP server at a web address, only for a remote agent. OpenCode's own connection
// belongs to the local work. This speaks no more of MCP than listing and using tools needs:
// https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
// and the same with sessions, as it was before.
//
// Nothing that the MCP server answers can be trusted. It never decides where something goes, and
// each call is sent once, because nobody can know whether it did something already.

import { setTimeout as sleep } from "node:timers/promises"

import { isUntrusted } from "./certificate.ts"
import type { Web } from "./configured.ts"
import { exactly } from "./direct.ts"
import { allTools, Failure, type Result, type Tool } from "./mcp.ts"

const MODERN = "2026-07-28"
const OLDER = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]
const CLIENT = { name: "oc-swarm", version: "1.0.0" }

/** In milliseconds, like all times here. */
const LONGEST_START = 30_000
/** Some older ones don't answer what they don't know. */
const LONGEST_PROBE = 10_000
/** The swarm's server gives up before. */
const LONGEST_CALL = 150_000
const LONGEST_GOODBYE = 5_000
/** Before it is worth renewing a sign-in again that it refused although it was new. */
const PATIENCE = 60_000
/** Unpacked, for everything that arrives for one request. */
const LARGEST_ANSWER = 32 * 1024 * 1024
const LARGEST_REFUSAL = 64 * 1024
const LONGEST_CHALLENGE = 8 * 1024
const MOST_EVENTS = 10_000
/** For one connection. */
const MOST_DECLINED = 100
/** How often it may close the connection and have us come back for the rest. */
const MOST_RETURNS = 100
const [SHORTEST_PAUSE, USUAL_PAUSE, LONGEST_PAUSE] = [250, 1_000, 10_000]
/** Of IDs that it chooses and we send back. */
const LONGEST_ID = 1_000
const DEEPEST_INPUT = 32

const NOTHING = "Nothing happened."
const NOBODY_KNOWS = "Nobody knows whether this happened, so check that before you try again."

/** Something went wrong here. `happened` says whether a call may have done something anyway. */
export class Trouble extends Error {
  readonly happened: "no" | "maybe"
  constructor(what: string, happened: "no" | "maybe" = "maybe") {
    super(what)
    this.happened = happened
  }
}
/** The MCP server said no, in its own words. */
class Refusal extends Failure {
  readonly code: unknown
  readonly data: unknown
  constructor({ message, code, data }: Problem) {
    super(typeof message === "string" && message.trim() ? message : "It failed.")
    this.code = code
    this.data = data
  }
}
/** It wants to know who asks. */
export class NeedsSignIn extends Failure {
  /** What it says about that, if this device has no sign-in for it yet. */
  readonly wants: Wants
  constructor(message: string, wants: Wants = {}) {
    super(message)
    this.wants = wants
  }
}
export type Wants = { metadata?: string | undefined; scope?: string | undefined }

/** The sign-in of the person, for one MCP server. */
export type Credentials = {
  /** Renews it before, if it is about to end. */
  token: () => Promise<string>
  /** The MCP server didn't accept this one, so this gets another one, or fails. */
  renew: (refused: string) => Promise<string>
}

type Problem = { message?: unknown; code?: unknown; data?: unknown }
type Message = { id?: unknown; method?: unknown; result?: unknown; error?: Problem | null }

export class WebCopy {
  /** Once nobody can use this any more. */
  readonly ended: Promise<void>
  private readonly web: Web
  private readonly credentials: Credentials | undefined
  private readonly over = new AbortController()
  private address: string
  private isReady = false
  /** What it speaks. Nothing until it said so. */
  private version: string | undefined
  /** Only older ones have that. */
  private session: string | undefined
  private asked = 0
  private declined = 0
  /** A token that was renewed because it refused the one before, and that it hasn't accepted yet. */
  private fresh: { token: string; at: number } | undefined
  /** The token that it got last. */
  private last: string | undefined
  /** Which parts of a tool's input also go in headers. */
  private readonly mirrored = new Map<string, Mirrored>()

  private constructor(web: Web, credentials?: Credentials) {
    this.web = web
    this.credentials = credentials
    this.address = new URL(web.url).href
    this.ended = new Promise((ended) => this.over.signal.addEventListener("abort", () => ended()))
  }

  /** Finds out what it speaks. */
  static async start(web: Web, left: AbortSignal, credentials?: Credentials) {
    const copy = new WebCopy(web, credentials)
    const signal = AbortSignal.any([left, AbortSignal.timeout(LONGEST_START)])
    try {
      await copy.connect(signal)
      copy.isReady = true
      return copy
    } catch (error) {
      copy.end()
      throw early(error)
    }
  }

  /** Everything that it can do. */
  async tools(left: AbortSignal): Promise<Tool[]> {
    const signal = AbortSignal.any([left, AbortSignal.timeout(LONGEST_START)])
    try {
      const all = await allTools((page) => this.ask("tools/list", page, signal))
      if (this.version !== MODERN) return all
      return all.filter(({ name, input }) => {
        const mirrored = mirroredIn(input)
        if (mirrored) this.mirrored.set(name, mirrored)
        return mirrored
      })
    } catch (error) {
      throw early(error)
    }
  }

  async use(tool: string, input: unknown, left: AbortSignal): Promise<Result> {
    const signal = AbortSignal.any([left, AbortSignal.timeout(LONGEST_CALL)])
    try {
      const more = { "mcp-name": encoded(tool), ...headersFor(this.mirrored.get(tool), input) }
      const result = (await this.ask("tools/call", { name: tool, arguments: input }, signal, more)) as Result & { resultType?: unknown }
      if (result.resultType === "input_required") throw new Failure("This tool asks for more than agents can answer, so it didn't finish.")
      return result
    } catch (error) {
      if (left.aborted) throw new Failure("This was stopped.")
      if (!(error instanceof Trouble)) throw error
      throw new Failure(`${error.message} ${error.happened === "no" ? `${NOTHING} Try again.` : NOBODY_KNOWS}`)
    }
  }

  /** Has it end now. */
  end() {
    if (this.over.signal.aborted) return
    this.over.abort()
    if (!this.session) return
    const signal = AbortSignal.timeout(LONGEST_GOODBYE)
    void this.request("DELETE", {}, undefined, signal).then(drop, () => {})
  }

  private async connect(signal: AbortSignal) {
    const { protocol = "auto" } = this.web
    if (protocol !== "legacy" && (await this.isModern(protocol, signal))) return
    const asks = { protocolVersion: OLDER[0], capabilities: {}, clientInfo: CLIENT }
    const { protocolVersion } = (await this.ask("initialize", asks, signal)) as { protocolVersion?: unknown }
    if (typeof protocolVersion !== "string" || !OLDER.includes(protocolVersion)) throw new Trouble(OTHER_VERSION)
    this.version = protocolVersion
    drop(await this.send({ method: "notifications/initialized" }, {}, signal))
  }

  /** Asks in the new way first, as the specification says. Older ones don't understand that. */
  private async isModern(protocol: "auto" | typeof MODERN, signal: AbortSignal) {
    this.version = MODERN
    const soon = AbortSignal.timeout(LONGEST_PROBE)
    let supported: unknown
    try {
      const found = (await this.ask("server/discover", {}, AbortSignal.any([signal, soon]))) as { supportedVersions?: unknown }
      supported = found.supportedVersions
    } catch (error) {
      // Nobody else has to be asked then. `Trouble` with "no" is about the way there.
      if (error instanceof NeedsSignIn || signal.aborted || (error instanceof Trouble && error.happened === "no")) throw error
      const { data } = error as { data?: { supported?: unknown } | null }
      supported = data?.supported
    }
    if (Array.isArray(supported) && supported.includes(MODERN)) return true
    if (protocol === MODERN) throw new Trouble(OTHER_VERSION)
    this.version = undefined
    return false
  }

  /** Sends one request, and waits for its result. */
  private async ask(method: string, params: object, left: AbortSignal, more: Record<string, string> = {}) {
    const signal = AbortSignal.any([left, this.over.signal])
    const id = (this.asked += 1)
    try {
      const response = await this.send({ id, method, params }, more, signal)
      return await this.resultIn(response, id, signal)
    } catch (error) {
      if (error instanceof Failure || error instanceof Trouble) throw error
      if (!signal.aborted) throw new Trouble("The connection to this MCP server broke.")
      // Newer ones know it from the end of the connection.
      if (method === "tools/call" && this.version !== MODERN) this.takeBack(id)
      throw new Trouble(this.over.signal.aborted ? "The device closed the connection to this MCP server." : "This MCP server took too long.")
    }
  }

  private takeBack(requestId: number) {
    const signal = AbortSignal.timeout(LONGEST_GOODBYE)
    void this.send({ method: "notifications/cancelled", params: { requestId } }, {}, signal).then(drop, () => {})
  }

  /** Sends a message, once. Whatever this returns was accepted. */
  private async send(message: { id?: unknown; method?: string; params?: object }, more: Record<string, string>, signal: AbortSignal) {
    const isModern = this.version === MODERN
    const { method, params } = message
    const body = JSON.stringify({ jsonrpc: "2.0", ...message, ...(isModern ? { params: { ...params, _meta: META } } : {}) })
    const headers = { "content-type": "application/json", ...(isModern && method ? { "mcp-method": method, ...more } : {}) }
    const isCall = method === "tools/call"
    let response = await this.request("POST", headers, body, signal, isCall)
    const { status } = response
    if (!this.isReady && isRedirect(status) && this.onlyAddsSlash(response)) {
      drop(response)
      response = await this.request("POST", headers, body, signal)
    }
    if (response.ok) {
      const session = response.headers.get("mcp-session-id")
      if (method === "initialize" && session && session.length <= LONGEST_ID) this.session = session
      return response
    }
    return this.refusedBy(response)
  }

  /** `once` is for what must not be sent again, even if it was refused before. */
  private async request(method: string, more: Record<string, string>, body: string | undefined, signal: AbortSignal, once = false): Promise<Response> {
    const headers = new Headers(this.web.headers)
    const own = { accept: "application/json, text/event-stream", ...more }
    for (const [name, value] of Object.entries(own)) headers.set(name, value)
    if (this.version) headers.set("mcp-protocol-version", this.version)
    if (this.session) headers.set("mcp-session-id", this.session)
    // Saying goodbye isn't worth a new one, and the person may have ended it already.
    const isBye = method === "DELETE"
    const token = isBye ? this.last : await this.credentials?.token()
    this.last = token
    if (token !== undefined) headers.set("authorization", `Bearer ${token}`)
    const how = { method, headers, signal }
    const response = await exactly(this.address, body === undefined ? how : { ...how, body }).catch((error) => {
      if (isUntrusted(error)) throw new Trouble("This device doesn't trust the certificate of this MCP server.", "no")
      if (neverArrived(error)) throw new Trouble("The device can't reach this MCP server.", "no")
      throw error
    })
    if (response.status !== 401 || isBye) {
      this.fresh = undefined
      return response
    }
    drop(response)
    if (token === undefined) throw new NeedsSignIn(`This MCP server didn't accept the sign-in of the device. ${NOTHING}`, wantsIn(response))
    // It may have ended early. If the next one doesn't work either, nothing does for a while.
    if (token === this.fresh?.token && Date.now() - this.fresh.at < PATIENCE) throw new Trouble("This MCP server doesn't accept the sign-in of the device.", "no")
    this.fresh = { token: await this.credentials!.renew(token), at: Date.now() }
    if (once) throw new Trouble("The sign-in for this MCP server had ended, and the device renewed it.", "no")
    return this.request(method, more, body, signal)
  }

  /** Many only answer at `/mcp/` and not at `/mcp`. Any other address is one that the person
   * didn't choose. */
  private onlyAddsSlash(response: Response) {
    const [from, to] = [new URL(this.address), URL.parse(response.headers.get("location") ?? "", this.address)]
    if (from.pathname.endsWith("/")) return false
    from.pathname += "/"
    if (to?.href !== from.href) return false
    this.address = to.href
    return true
  }

  private async refusedBy(response: Response): Promise<never> {
    const { status } = response
    if (isRedirect(status)) {
      const to = URL.parse(response.headers.get("location") ?? "", this.address)?.origin.slice(0, 300)
      drop(response)
      const where = to && to !== "null" ? ` (${to})` : ""
      // Others may have done something before they said that.
      const happened = status === 307 || status === 308 ? "no" : "maybe"
      throw new Trouble(`This MCP server leads to another address${where}, and nothing is sent there.`, happened)
    }
    if (status === 403 && /\berror="?insufficient_scope\b/.test(challengeOf(response))) {
      drop(response)
      throw new Failure(`The sign-in of the person you work for doesn't allow this here. ${NOTHING}`)
    }
    if (status === 404 && this.session) {
      drop(response)
      this.session = undefined
      this.end()
      throw new Trouble("This MCP server forgot the connection of the device.", "no")
    }
    if (status >= 500 || status === 408) {
      drop(response)
      throw new Trouble(`This MCP server had a problem (${status}).`)
    }
    const message = parsed(await textOf(response, LARGEST_REFUSAL).catch(() => ""))
    // The person or its owner changed a tool, and the headers for it. The next call finds out.
    if (message?.error?.code === WRONG_HEADERS && this.isReady) this.end()
    if (message?.error) throw new Refusal(message.error)
    throw new Failure(`This MCP server refused this (${status}).`)
  }

  private async resultIn(response: Response, id: number, signal: AbortSignal) {
    if (typeOf(response) === "application/json") return resultOf(parsed(await textOf(response, LARGEST_ANSWER)), id)
    const seen = { size: 0, events: 0 }
    const place = { id: "", pause: USUAL_PAUSE }
    for (let returns = 0; ; returns += 1) {
      if (typeOf(response) !== "text/event-stream") {
        drop(response)
        throw new Trouble(UNREADABLE)
      }
      try {
        for await (const { data, id: at, pause } of eventsIn(response, seen)) {
          if (at !== undefined) place.id = at
          if (pause !== undefined) place.pause = Math.min(Math.max(pause, SHORTEST_PAUSE), LONGEST_PAUSE)
          const message = data ? parsed(data) : undefined
          if (!message) continue
          if (typeof message.method === "string") this.decline(message)
          else if (message.id === id) return resultOf(message, id)
        }
      } catch (error) {
        if (error instanceof Failure || error instanceof Trouble || signal.aborted) throw error
      }
      // Older ones may close the connection at any time, and keep the rest for whoever asks. That
      // only reads, so it can't have anything happen twice.
      if (this.version === MODERN || !place.id || place.id.length > LONGEST_ID || returns >= MOST_RETURNS)
        throw new Trouble("The connection to this MCP server broke.")
      await sleep(place.pause, undefined, { signal })
      response = await this.request("GET", { accept: "text/event-stream", "last-event-id": place.id }, undefined, signal)
      if (!response.ok) {
        drop(response)
        throw new Trouble("The connection to this MCP server broke.")
      }
    }
  }

  /** Older ones may ask something meanwhile. Agents can't answer, and nobody here is asked. */
  private decline({ id, method }: Message) {
    if (id === undefined || this.version === MODERN || this.declined >= MOST_DECLINED) return
    this.declined += 1
    const answer = method === "ping" ? { result: {} } : { error: { code: -32601, message: "Not available" } }
    const signal = AbortSignal.any([this.over.signal, AbortSignal.timeout(LONGEST_GOODBYE)])
    void this.send({ id, ...answer }, {}, signal).then(drop, () => {})
  }
}

const UNREADABLE = "This MCP server gave an answer that the device can't read."
const OTHER_VERSION = "This MCP server speaks another version of MCP."
const WRONG_HEADERS = -32020
const META = {
  "io.modelcontextprotocol/protocolVersion": MODERN,
  "io.modelcontextprotocol/clientInfo": CLIENT,
  "io.modelcontextprotocol/clientCapabilities": {},
}

/** Before any call, so nothing can have happened. People read this too, and have to see which
 * words aren't ours. */
function early(error: unknown) {
  if (error instanceof Trouble) return new Failure(`${error.message} ${NOTHING}`)
  return error instanceof Refusal ? new Failure(`This MCP server says: “${error.message}”`) : error
}

const isRedirect = (status: number) => status >= 300 && status < 400

/** Only errors that surely come before anything was sent. */
function neverArrived(error: unknown) {
  const { code, cause } = error as { code?: unknown; cause?: { code?: unknown } }
  return ["ECONNREFUSED", "ENOTFOUND", "EAI_AGAIN"].includes(String(code ?? cause?.code))
}

const typeOf = ({ headers }: Response) => headers.get("content-type")?.split(";")[0]!.trim().toLowerCase()

const challengeOf = ({ headers }: Response) => (headers.get("www-authenticate") ?? "").slice(0, LONGEST_CHALLENGE)

/** What it says about signing in: https://datatracker.ietf.org/doc/html/rfc9728#section-5.1 */
function wantsIn(response: Response): Wants {
  const said = new Map<string, string>()
  for (const [, name, quoted, plain] of challengeOf(response).matchAll(/\b(resource_metadata|scope)=(?:"([^"\\]*)"|([^\s,"]+))/g))
    said.set(name!, quoted ?? plain ?? "")
  return { metadata: said.get("resource_metadata"), scope: said.get("scope") }
}

/** Closes the connection of an answer that nobody reads. */
export const drop = ({ body }: Response) => void body?.cancel().catch(() => {})

function parsed(text: string): Message | undefined {
  try {
    const message = JSON.parse(text)
    return typeof message === "object" && message !== null && !Array.isArray(message) ? message : undefined
  } catch {
    return undefined
  }
}

function resultOf(message: Message | undefined, id: number) {
  if (message?.error) throw new Refusal(message.error)
  const { result } = message ?? {}
  if (message?.id !== id || typeof result !== "object" || result === null) throw new Trouble(UNREADABLE)
  return result
}

/** What arrives, as text, until it is too much. */
async function* partsOf(response: Response, seen: { size: number }, most: number) {
  const reader = response.body?.getReader()
  if (!reader) return
  const decoder = new TextDecoder()
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) return
      seen.size += value.length
      if (seen.size > most) throw new Trouble("The answer of this MCP server was too large.")
      yield decoder.decode(value, { stream: true })
    }
  } finally {
    void reader.cancel().catch(() => {})
  }
}

export async function textOf(response: Response, most: number) {
  const all: string[] = []
  for await (const part of partsOf(response, { size: 0 }, most)) all.push(part)
  return all.join("")
}

type Event = { data: string; id?: string; pause?: number }

/** Server-sent events: https://html.spec.whatwg.org/multipage/server-sent-events.html */
async function* eventsIn(response: Response, seen: { size: number; events: number }): AsyncGenerator<Event> {
  let rest: string[] = []
  let data: string[] = []
  let event: Omit<Event, "data"> & { type?: string } = {}
  for await (const part of partsOf(response, seen, LARGEST_ANSWER)) {
    // A line can come in many parts, and is only put together once it is complete.
    if (!/[\r\n]/.test(part)) {
      rest.push(part)
      continue
    }
    const text = rest.join("") + part
    // The other half of this line break may still be on its way.
    const end = text.endsWith("\r") ? text.length - 1 : text.length
    const lines = text.slice(0, end).split(/\r\n|\r|\n/)
    rest = [lines.pop()! + text.slice(end)]
    for (const line of lines) {
      if (line) {
        const [, name, value = ""] = /^([^:]*)(?:: ?([^]*))?$/.exec(line)!
        if (name === "data") data.push(value)
        else if (name === "event") event.type = value
        else if (name === "id" && !value.includes("\0")) event.id = value
        else if (name === "retry" && /^\d{1,9}$/.test(value)) event.pause = Number(value)
        continue
      }
      seen.events += 1
      if (seen.events > MOST_EVENTS) throw new Trouble("The answer of this MCP server was too large.")
      const { type = "message", ...about } = event
      yield { ...about, data: type === "message" ? data.join("\n") : "" }
      data = []
      event = {}
    }
  }
}

/** The headers that a tool's description wants, each with the way to its value in the input. */
type Mirrored = Map<string, string[]>

/** Newer MCP servers can have parts of an input repeated in headers. Returns nothing for a tool
 * that asks for that in a way that it may not, and which nobody should use then. */
export function mirroredIn(schema: unknown): Mirrored | undefined {
  const found: Mirrored = new Map()
  const names = new Set<string>()
  /** `way` is missing where such a value can't be found for certain. */
  const isFine = (part: unknown, way: string[] | undefined, depth: number): boolean => {
    if (typeof part !== "object" || part === null) return true
    if (depth > DEEPEST_INPUT) return false
    if (Array.isArray(part)) return part.every((one) => isFine(one, undefined, depth + 1))
    const { "x-mcp-header": name, ...rest } = part as Record<string, unknown>
    if (name !== undefined) {
      const { type } = rest
      if (typeof name !== "string" || !/^[\w!#$%&'*+.^`|~-]{1,100}$/.test(name) || names.has(name.toLowerCase())) return false
      if (!way?.length || !["string", "integer", "boolean"].includes(String(type))) return false
      names.add(name.toLowerCase())
      found.set(`mcp-param-${name}`, way)
    }
    return Object.entries(rest).every(([key, value]) => {
      if (key !== "properties" || typeof value !== "object" || value === null) return isFine(value, undefined, depth + 1)
      return Object.entries(value).every(([key, one]) => isFine(one, way && [...way, key], depth + 1))
    })
  }
  return isFine(schema, [], 0) ? found : undefined
}

function headersFor(mirrored: Mirrored | undefined, input: unknown) {
  const headers: Record<string, string> = {}
  for (const [name, way] of mirrored ?? []) {
    let value = input
    for (const key of way) value = typeof value === "object" && value !== null && Object.hasOwn(value, key) ? (value as Record<string, unknown>)[key] : undefined
    if (["string", "number", "boolean"].includes(typeof value)) headers[name] = encoded(String(value))
  }
  return headers
}

/** What a header can't have goes there in another form, so an input can't add one. */
export const encoded = (value: string) =>
  /^(?! )[\x20-\x7e]*(?<! )$/.test(value) && !/^=\?base64\?.*\?=$/.test(value) ? value : `=?base64?${Buffer.from(value).toString("base64")}?=`
