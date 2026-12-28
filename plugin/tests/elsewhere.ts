// An MCP server at a web address, for the tests. It is as strict as the specification, counts
// what its tools do, and can do everything that a bad or broken one does.

import { randomUUID } from "node:crypto"
import { createServer, type IncomingHttpHeaders, type IncomingMessage, type ServerResponse } from "node:http"
import { createServer as createSecureServer } from "node:https"
import type { AddressInfo } from "node:net"
import { setTimeout as sleep } from "node:timers/promises"

import type { Login } from "./login.ts"

const MODERN = "2026-07-28"
/** What newer ones say in each result, and in those that a client may keep. */
const DONE = { resultType: "complete" }
const FOR_NOW = { ttlMs: 0, cacheScope: "private" }

type Got = { method: string; path: string; headers: IncomingHttpHeaders; body: Message }
type Message = { id?: number | string; method?: string; params?: Record<string, any>; result?: unknown; error?: unknown }
type Instead = (response: ServerResponse, message: Message, request: IncomingMessage) => unknown

export class Elsewhere {
  readonly requests: Got[] = []
  /** Each time that a tool did something. */
  readonly uses: string[] = []
  /** Does something else for the next request with this method, of MCP or of HTTP. */
  readonly instead = new Map<string, Instead>()
  /** Newer ones have no sessions. */
  isNew = true
  /** The header that it wants, if any. */
  key: string | undefined
  /** Where people have to sign in, if they do. */
  login: Login | undefined
  /** Changes what it says about that. */
  signsIn: Record<string, unknown> = {}
  /** Changes what it says to someone who isn't signed in. */
  challenge: string | undefined
  /** What its tools say about themselves. */
  about = "Does it"
  /** The names of more tools, which do the same as "echo". */
  more: string[] = []
  readonly sessions = new Set<string>()
  url = ""
  private readonly server

  /** Use `start`, unless only its tools matter. */
  constructor(tls?: { key: string; cert: string }) {
    const answer = (request: IncomingMessage, response: ServerResponse) => void this.answer(request, response).catch(() => response.destroy())
    this.server = tls ? createSecureServer(tls, answer) : createServer(answer)
  }

  static async start(tls?: { key: string; cert: string }) {
    const one = new Elsewhere(tls)
    await new Promise<void>((ready) => one.server.listen(0, "127.0.0.1", ready))
    one.url = `${tls ? "https://localhost" : "http://127.0.0.1"}:${(one.server.address() as AddressInfo).port}/mcp`
    return one
  }

  stop() {
    this.server.closeAllConnections()
    this.server.close()
  }

  /** The requests that had this method of MCP or of HTTP. */
  asked = (method: string) => this.requests.filter((one) => one.body.method === method || one.method === method)

  tools() {
    const tool = (name: string, properties = {}) => ({ name, description: this.about, inputSchema: { type: "object", properties } })
    return [
      tool("echo", { text: { type: "string" } }),
      tool("tell"),
      tool("slow"),
      tool("region", { where: { type: "object", properties: { region: { type: "string", "x-mcp-header": "Region" } } } }),
      ...this.more.map((name) => tool(name, { text: { type: "string" } })),
    ]
  }

  private async answer(request: IncomingMessage, response: ServerResponse) {
    let text = ""
    for await (const part of request) text += part
    const body: Message = text ? JSON.parse(text) : {}
    const { method = "", url: path = "", headers } = request
    this.requests.push({ method, path, headers, body })
    for (const name of [body.method ?? "", method]) {
      const instead = this.instead.get(name)
      if (!instead) continue
      this.instead.delete(name)
      return instead(response, body, request)
    }
    const { origin, pathname } = new URL(this.url)
    if (this.login && path === `/.well-known/oauth-protected-resource${pathname}`)
      return response.writeHead(200, { "content-type": "application/json" }).end(
        JSON.stringify({ resource: this.url, authorization_servers: [this.login.url], scopes_supported: ["read"], ...this.signsIn }),
      )
    if (path.split("?")[0] !== pathname) return response.writeHead(404).end()
    if (this.key && headers["x-key"] !== this.key) return response.writeHead(401, { "www-authenticate": "Bearer" }).end()
    if (this.login && !this.login.accepts(headers.authorization, this.url)) {
      const challenge = this.challenge ?? `Bearer error="invalid_token", resource_metadata="${origin}/.well-known/oauth-protected-resource${pathname}"`
      return response.writeHead(401, { "www-authenticate": challenge }).end()
    }
    return this.isNew ? this.answerNew(headers, body, response) : this.answerOld(method, headers, body, response)
  }

  private async answerNew(headers: IncomingHttpHeaders, message: Message, response: ServerResponse) {
    const { id, method, params } = message
    const wrong = (code: number, status = 400, data?: object) => json(response, { id, error: { code, message: "Not like this", data } }, status)
    const { _meta: meta } = params ?? {}
    if (headers["mcp-protocol-version"] !== MODERN) return wrong(-32022, 400, { supported: [MODERN] })
    const name = method === "tools/call" ? params!.name : undefined
    const region = params?.arguments?.where?.region
    const fits =
      meta?.["io.modelcontextprotocol/protocolVersion"] === MODERN &&
      meta["io.modelcontextprotocol/clientCapabilities"] &&
      headers["mcp-method"] === method &&
      decoded(headers["mcp-name"]) === name &&
      decoded(headers["mcp-param-region"]) === (typeof region === "string" ? region : undefined)
    if (!fits) return wrong(-32020)
    if (method === "server/discover")
      return json(response, { id, result: { ...DONE, ...FOR_NOW, supportedVersions: [MODERN], capabilities: { tools: {} } } })
    if (method === "tools/list") return json(response, { id, result: { ...DONE, ...FOR_NOW, ...this.page(params) } })
    if (method !== "tools/call") return wrong(-32601, 404)
    response.on("close", () => response.writableFinished || this.uses.push("stopped"))
    json(response, { id, result: { ...DONE, ...(await this.use(params!, headers)) } })
  }

  private async answerOld(http: string, headers: IncomingHttpHeaders, message: Message, response: ServerResponse) {
    const { id, method, params } = message
    if (method === "initialize") {
      if (headers["mcp-protocol-version"]) return response.writeHead(400).end("What?")
      const session = randomUUID()
      this.sessions.add(session)
      response.setHeader("mcp-session-id", session)
      return json(response, { id, result: { protocolVersion: "2025-11-25", capabilities: { tools: {} }, serverInfo: { name: "old", version: "1" } } })
    }
    const session = String(headers["mcp-session-id"] ?? "")
    if (!session) return response.writeHead(400).end("No session")
    if (!this.sessions.has(session)) return response.writeHead(404).end()
    if (headers["mcp-protocol-version"] !== "2025-11-25") return response.writeHead(400).end("Another version")
    if (http === "DELETE") {
      this.sessions.delete(session)
      return response.writeHead(200).end()
    }
    // Nothing is kept for anyone who comes back, unless a test does that.
    if (http === "GET") return response.writeHead(405).end()
    if (id === undefined || !method) return response.writeHead(202).end()
    if (method === "tools/list") return json(response, { id, result: this.page(params) })
    if (method !== "tools/call") return json(response, { id, error: { code: -32601, message: "Unknown" } })
    // With all that may come before a result.
    stream(response, ": hello\r\n\r\nid: 1\r\ndata:\r\n\r\n")
    response.write(event({ id: "q", method: "elicitation/create", params: { message: "Your password?" } }, 2))
    response.write(event({ method: "notifications/progress", params: {} }))
    response.end(event({ id, result: await this.use(params!, headers) }, 3))
  }

  /** On two pages. */
  private page = ({ cursor }: Record<string, unknown> = {}) =>
    cursor ? { tools: this.tools().slice(2) } : { tools: this.tools().slice(0, 2), nextCursor: "more" }

  async use({ name, arguments: input }: Record<string, any>, headers: IncomingHttpHeaders) {
    if (name === "slow") await sleep((input.seconds ?? 3) * 1000)
    this.uses.push(name)
    const said = name === "tell" ? JSON.stringify(headers) : name === "region" ? `In ${input.where?.region}` : `You said ${input.text}`
    return { content: [{ type: "text", text: said }] }
  }
}

const decoded = (value: string | string[] | undefined) => {
  const [, coded] = /^=\?base64\?(.*)\?=$/.exec(String(value)) ?? []
  return coded === undefined ? value : Buffer.from(coded, "base64").toString()
}

export const json = (response: ServerResponse, message: object, status = 200) =>
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify({ jsonrpc: "2.0", ...message }))
export const event = (message: object, id?: number) =>
  `${id === undefined ? "" : `id: ${id}\n`}event: message\ndata: ${JSON.stringify({ jsonrpc: "2.0", ...message })}\n\n`
export const stream = (response: ServerResponse, start = "") => response.writeHead(200, { "content-type": "text/event-stream; charset=utf-8" }).write(start || ":\n\n")
