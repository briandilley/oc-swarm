// Stands in for OpenAI in tests: signing in with ChatGPT, and using the plan. It never connects
// to OpenAI. It is as strict as OpenAI's documentation says, so that whatever the daemon does
// wrong shows up here:
// https://developers.openai.com/siwc/token-sharing-open-source

import { execFileSync } from "node:child_process"
import { createHash, generateKeyPairSync, randomUUID } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import http from "node:http"
import https from "node:https"
import net from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { zstdDecompressSync } from "node:zlib"

import { exportJWK, SignJWT } from "jose"

const ISSUER = "https://auth.openai.com"
const API = "https://api.openai.com/v1"
const SCOPE = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
/** Tests look for this everywhere it doesn't belong. All codes, logins and clients have it. */
export const SECRET = "stand-in-secret"
const MODELS = [
  { slug: "gpt-6.2-sol", display_name: "GPT-6.2 Sol", visibility: "list" },
  { slug: "gpt-6.3-astra", display_name: "GPT-6.3 Astra", visibility: "list" },
  { slug: "gpt-hidden", display_name: "Hidden", visibility: "hide" },
]

/** All that a request may have. Anything else is refused, so that a new OpenCode can't add to it. */
const FIELDS = [
  ...["model", "input", "instructions", "store", "stream", "include", "reasoning", "text"],
  ...["tools", "tool_choice", "parallel_tool_calls", "prompt_cache_key"],
]
const HEADERS = [
  ...["host", "connection", "authorization", "content-type", "content-length", "content-encoding", "accept"],
  // Those that Node adds by itself.
  ...["accept-language", "accept-encoding", "sec-fetch-mode", "user-agent"],
]
const LONGEST = 1024 * 1024
/** In tokens. More than any model here takes. */
const FULL = 2_000_000
/** In milliseconds. Longer than it takes to stop a daemon that doesn't wait for this. */
const LATE = 8_000

const secret = (kind) => `${kind}-${SECRET}-${randomUUID()}`
const part = (content) => Buffer.from(JSON.stringify(content)).toString("base64url")
/** In the form that OpenAI documents, only without a real signature. It says for whom it is. */
const accessOf = ({ sub }, client) =>
  [part({ alg: "RS256" }), part({ sub, aud: API, client_id: client, iss: ISSUER }), secret("access")].join(".")
const json = (response, status, body) =>
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body))

export class OpenAI {
  /** Everything that arrived, with the address and the form or JSON in it. */
  requests = []
  /** The sessions that people began, by what renews them. */
  sessions = new Map()
  clients = new Map()
  codes = new Map()
  /** How long a login is valid, in seconds. */
  lifetime = 3600
  /** What happens instead of an answer, by path. "lost" does the work, but never answers. "late" does
   * it at once, and answers after a while. */
  trouble = {}
  /** Whether the same account gets the same client again. OpenAI doesn't say if it does. */
  knowsClients = false
  /** Whether a renewal leaves what renews it as it is, and doesn't send it again. */
  keepsRefresh = false
  /** Whether this repeats secrets when it refuses something. */
  repeats = false
  /** Answers each code with this instead of a login: `{ status, answer }`. */
  refuses
  /** What is different in the answer with a login. Without a value, it's missing. */
  lacks = {}
  /** That answer ends before it is whole. */
  breaksOff = false
  /** Accounts that have reached a limit, by `sub`. "late" says so after beginning to answer. */
  limits = new Map()
  /** Goes on with each prompt that starts with "wait", by whose it is. */
  waiting = new Map()
  /** Codes to refuse the next requests to a plan with, as `[status, code]`. */
  refusals = []
  /** What requests had that a plan doesn't take. OpenCode doesn't show that for titles. */
  unsupported = []
  /** Whether logins say nothing about whose they are. */
  isOpaque = false
  /** Changes what is in ID tokens. */
  claims = {}

  static async start() {
    const one = new OpenAI()
    await one.listen()
    return one
  }

  async listen() {
    this.folder = mkdtempSync(join(tmpdir(), "openai-"))
    /** What makes the daemon trust this. */
    this.certificate = join(this.folder, "certificate.pem")
    const key = join(this.folder, "key.pem")
    execFileSync("openssl", [
      ...["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=stand-in"],
      ...["-addext", "subjectAltName=DNS:auth.openai.com,DNS:api.openai.com"],
      ...["-keyout", key, "-out", this.certificate],
    ], { stdio: "ignore" })
    const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 })
    this.key = privateKey
    this.wrongKey = generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey
    this.keys = { keys: [{ ...(await exportJWK(publicKey)), kid: "one", alg: "RS256", use: "sig" }] }
    this.server = https.createServer({ key: readFileSync(key), cert: readFileSync(this.certificate) })
    this.server.on("request", (request, response) => {
      this.answer(request, response).catch((error) => {
        console.error(error)
        json(response, 500, { error: { message: String(error) } })
      })
    })
    // OpenCode prefers these for OpenAI, but they would pass by every check of the daemon.
    this.server.on("upgrade", (_, socket) => {
      this.unsupported.push("WebSocket")
      socket.end("HTTP/1.1 400 Bad Request\r\n\r\n")
    })
    // Like the worker's proxy, but only for this.
    this.proxy = http.createServer((_, response) => response.writeHead(403).end())
    this.proxy.on("connect", ({ url }, socket) => {
      // Also one that is refused, because a daemon can end at any moment.
      socket.on("error", () => {})
      if (!["auth.openai.com:443", "api.openai.com:443"].includes(url)) return socket.end("HTTP/1.1 403 Forbidden\r\n\r\n")
      const { port } = this.server.address()
      const there = net.connect(port, "127.0.0.1", () => socket.write("HTTP/1.1 200 OK\r\n\r\n"))
      there.pipe(socket).pipe(there)
      there.on("error", () => socket.destroy())
      socket.on("error", () => there.destroy())
    })
    for (const server of [this.server, this.proxy])
      await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
  }

  close() {
    for (const server of [this.server, this.proxy]) {
      server.close()
      server.closeAllConnections()
    }
    rmSync(this.folder, { recursive: true })
  }

  /** What a daemon needs to reach this instead of OpenAI. */
  environment() {
    const proxy = `http://127.0.0.1:${this.proxy.address().port}`
    return { HTTPS_PROXY: proxy, HTTP_PROXY: proxy, NODE_USE_ENV_PROXY: "1", NODE_EXTRA_CA_CERTS: this.certificate }
  }

  /**
   * What a person does in their browser: signs in and agrees. Returns the address that OpenAI
   * then sends the browser to. An account is `{ sub, email }`.
   */
  signIn(address, account, { scope = SCOPE, declines = false, error = declines ? "access_denied" : undefined } = {}) {
    const url = new URL(address)
    const asked = Object.fromEntries(url.searchParams)
    const { client_id, redirect_uri, state, ext_agent_host_id: host } = asked
    const isNew = client_id === "dynamic_agent_client"
    const wrong = (what) => {
      throw new Error(`OpenAI would refuse this address: ${what}`)
    }
    if (`${url.origin}${url.pathname}` !== `${ISSUER}/api/accounts/authorize`) wrong("where it goes")
    if (asked.scope !== SCOPE || asked.resource !== API || asked.response_type !== "code") wrong("what it asks for")
    if (asked.code_challenge_method !== "S256" || !asked.code_challenge || !state || !asked.nonce) wrong("no protection")
    if (!/^http:\/\/127\.0\.0\.1:\d+\/auth\/callback$/.test(redirect_uri)) wrong(redirect_uri)
    if (!/^urn:uuid:[0-9a-f-]{36}$/.test(host)) wrong(host)
    if (isNew !== "agent_name_hint" in asked) wrong("its name")
    const back = new URL(redirect_uri)
    if (error) {
      back.searchParams.set("error", error)
      // Whatever it says, nobody may see it.
      back.searchParams.set("error_description", `It says ${SECRET}`)
      back.searchParams.set("state", state)
      back.searchParams.set("iss", ISSUER)
      return back.href
    }
    let client = client_id
    if (isNew) {
      const known = [...this.clients].find(([, one]) => one.sub === account.sub && one.host === host)
      client = (this.knowsClients && known?.[0]) || secret("oaiapp")
      this.clients.set(client, { sub: account.sub, host })
    } else if (!this.clients.has(client)) wrong("an unknown client")
    const code = secret("code")
    this.codes.set(code, { client, account, scope, asked })
    back.searchParams.set("code", code)
    back.searchParams.set("scope", scope)
    // In this order, as the real one sent it on 2027-01-01. Its guide doesn't have `iss`.
    back.searchParams.set("state", state)
    back.searchParams.set("iss", ISSUER)
    if (isNew) back.searchParams.set("client_id", client)
    return back.href
  }

  /** What renews the logins that still work. */
  open() {
    return [...this.sessions].filter(([, one]) => !one.over).map(([refresh]) => refresh)
  }

  /** Whose login a request has, or nothing if it doesn't work. */
  whose(request) {
    const access = request.headers.authorization?.replace("Bearer ", "")
    const session = [...this.sessions.values()].find((one) => one.access === access)
    return session && !session.revoked && session.until > Date.now() ? session : undefined
  }

  async answer(request, response) {
    const parts = []
    for await (const part of request) parts.push(part)
    const bytes = Buffer.concat(parts)
    const isPacked = request.headers["content-encoding"] === "zstd"
    const body = String(isPacked ? zstdDecompressSync(bytes) : bytes)
    const path = request.url
    const isForm = request.headers["content-type"]?.startsWith("application/x-www-form-urlencoded")
    const form = isForm ? Object.fromEntries(new URLSearchParams(body)) : undefined
    this.requests.push({ path, form, body, headers: request.headers, sub: this.whose(request)?.account.sub })
    const trouble = this.trouble[path]
    if (typeof trouble === "number") return json(response, trouble, { detail: "Try again later" })
    if (trouble === "away") return request.socket.destroy()
    if (trouble === "lost") response = { writeHead: () => ({ end: () => request.socket.destroy() }) }
    if (trouble === "late") {
      const real = response
      response = { writeHead: (...head) => ({ end: (body) => setTimeout(() => real.writeHead(...head).end(body), LATE) }) }
    }
    const host = request.headers.host
    if (host === "auth.openai.com" && path === "/api/accounts/oauth/token") return this.token(form, response)
    if (host === "auth.openai.com" && path === "/api/accounts/oauth/revoke") return this.revoke(form, response)
    if (host === "auth.openai.com" && path === "/.well-known/jwks.json") return json(response, 200, this.keys)
    if (host === "api.openai.com" && path === "/v1/models") {
      if (!this.whose(request)) return json(response, 401, { detail: "Unauthorized" })
      return json(response, 200, { models: MODELS })
    }
    if (host === "api.openai.com" && path === "/v1/responses") return this.respond(request, body, bytes.length, response)
    json(response, 404, { error: { message: `${host} has no ${path}` } })
  }

  /** Answers with whose plan it is and what it heard. "tool:" in a prompt asks for one first. */
  async respond(request, text, length, response) {
    const session = this.whose(request)
    if (!session) return json(response, 401, { detail: "Unauthorized" })
    const refuse = (status, code, more) => json(response, status, { error: { code, message: `Refused: ${code}`, ...more } })
    if (length > LONGEST) return json(response, 413, { detail: "Too large" })
    const [refusal] = this.refusals.splice(0, 1)
    if (refusal) return refuse(...refusal)
    if (this.limits.get(session.account.sub) === "now") return refuse(429, "subscription_sharing_usage_limit_exceeded")
    const unsupported = (param) => {
      this.unsupported.push(param)
      return refuse(400, "subscription_sharing_unsupported_capability", { param })
    }
    const body = JSON.parse(text)
    for (const name of Object.keys(body)) if (!FIELDS.includes(name)) return unsupported(name)
    for (const name of Object.keys(request.headers)) if (!HEADERS.includes(name)) return unsupported(`header ${name}`)
    if (body.store !== false || body.stream !== true || !Array.isArray(body.input)) return unsupported("store")
    if (body.input.some(({ role }) => role === "system")) return unsupported("input")
    if ((body.tools ?? []).some(({ type }) => type !== "namespace" && type !== "web_search")) return unsupported("tools")
    if (!MODELS.some(({ slug }) => slug === body.model)) return refuse(404, "model_not_found")

    response.writeHead(200, { "content-type": "text/event-stream" })
    const send = (event) => response.write(`event: ${event.type}\r\ndata: ${JSON.stringify(event)}\r\n\r\n`)
    const id = randomUUID()
    const said = body.input.filter(({ role }) => role === "user").map(({ content }) => content.findLast(({ text }) => text)?.text)
    // After "full", no more fits into the conversation, so OpenCode asks for a summary.
    const input_tokens = said.at(-1)?.startsWith("full") ? FULL : 10
    const usage = { input_tokens, output_tokens: 5, total_tokens: input_tokens + 5 }
    const finish = (output) => {
      send({ type: "response.output_item.done", output_index: 0, item: output })
      send({ type: "response.completed", response: { id, status: "completed", output: [output], usage } })
      response.end()
    }
    send({ type: "response.created", response: { id } })
    const tools = body.input.filter(({ type }) => type === "additional_tools").flatMap(({ tools }) => tools)
    const since = body.input.slice(body.input.findLastIndex(({ role }) => role === "user"))
    const results = since.filter(({ type }) => ["function_call_output", "custom_tool_call_output"].includes(type))
    const [, tool, input] = /^tool: (\w+) (.*)/s.exec(said.at(-1) ?? "") ?? []
    const known = tools.find(({ name }) => name === tool)
    if (known?.type === "custom" && !results.length) {
      // Its input is any text, not JSON.
      const call = { id: "call", type: "custom_tool_call", call_id: id, name: tool, input }
      send({ type: "response.output_item.added", output_index: 0, item: { ...call, input: "" } })
      send({ type: "response.custom_tool_call_input.delta", item_id: "call", output_index: 0, delta: input })
      return finish({ ...call, status: "completed" })
    }
    if (known && !results.length) {
      const call = { id: "call", type: "function_call", call_id: id, name: tool, arguments: input }
      send({ type: "response.output_item.added", output_index: 0, item: { ...call, arguments: "" } })
      send({ type: "response.function_call_arguments.done", item_id: "call", output_index: 0, arguments: call.arguments })
      return finish({ ...call, status: "completed" })
    }
    // Requests for titles have no tools.
    if (said.at(-1)?.startsWith("wait") && tools.length)
      await new Promise((resolve) => this.waiting.set(session.account.sub, resolve))
    const sumsUp = said.at(-1)?.includes("You MUST summarize the conversation")
    const heard = `${session.account.sub} heard: ${said.at(-1)} ${results.map(({ output }) => JSON.stringify(output))}`
    const answer = sumsUp ? "## Objective\n- In short" : heard
    const message = { id: "message", type: "message", role: "assistant" }
    send({ type: "response.output_item.added", output_index: 0, item: { ...message, content: [] } })
    if (this.limits.get(session.account.sub) === "late") {
      const error = { code: "subscription_sharing_usage_limit_exceeded", message: "Limit" }
      send({ type: "response.failed", response: { id, status: "failed", error } })
      return response.end()
    }
    // In pieces that don't end with a line.
    const delta = `data: ${JSON.stringify({ type: "response.output_text.delta", item_id: "message", output_index: 0, content_index: 0, delta: answer })}\n\n`
    response.write(delta.slice(0, 20))
    setTimeout(() => {
      response.write(delta.slice(20))
      finish({ ...message, content: [{ type: "output_text", text: answer }] })
    }, 20)
  }

  async token(form, response) {
    const refuse = (error) => json(response, 400, { error })
    if (this.repeats) return refuse(`I got ${form.code_verifier ?? form.refresh_token}`)
    if (form.resource !== API) return refuse("invalid_target")
    if (form.grant_type === "refresh_token") {
      const old = this.sessions.get(form.refresh_token)
      if (!old || old.client !== form.client_id || old.revoked) return refuse("invalid_grant")
      if (old.over) return json(response, 401, { error: { code: "refresh_token_reused" } })
      if (this.keepsRefresh) {
        Object.assign(old, { access: accessOf(old.account, old.client), until: Date.now() + this.lifetime * 1000 })
        return json(response, 200, { access_token: old.access, token_type: "Bearer", expires_in: this.lifetime })
      }
      old.over = true
      return json(response, 200, this.issue(old))
    }
    if (this.refuses) return json(response, this.refuses.status ?? 400, this.refuses.answer)
    const { client, account, scope, asked } = this.codes.get(form.code) ?? {}
    this.codes.delete(form.code)
    const challenge = createHash("sha256").update(form.code_verifier ?? "").digest("base64url")
    if (!client || client !== form.client_id || challenge !== asked.code_challenge) return refuse("invalid_grant")
    if (form.redirect_uri !== asked.redirect_uri) return refuse("invalid_grant")
    const token = new SignJWT({ nonce: asked.nonce, email: account.email, name: "Riley", secret: SECRET, ...this.claims })
      .setProtectedHeader({ alg: "RS256", kid: this.claims.kid ?? "one" })
      .setIssuer(this.claims.iss ?? ISSUER)
      .setAudience(this.claims.aud ?? client)
      .setSubject(this.claims.sub ?? account.sub)
      .setIssuedAt()
      .setExpirationTime(this.claims.exp ?? "1h")
    const id_token = await token.sign(this.claims.forged ? this.wrongKey : this.key)
    const answer = JSON.stringify({ ...this.issue({ client, account, scope }), id_token, ...this.lacks })
    response.writeHead(200, { "content-type": "application/json" }).end(this.breaksOff ? answer.slice(0, -9) : answer)
  }

  issue({ client, account, scope }) {
    const access = this.isOpaque ? secret("access") : accessOf(account, client)
    const refresh = secret("refresh")
    this.sessions.set(refresh, { client, account, scope, access, until: Date.now() + this.lifetime * 1000 })
    return { access_token: access, refresh_token: refresh, token_type: "Bearer", expires_in: this.lifetime, scope }
  }

  revoke(form, response) {
    const session = this.sessions.get(form.token)
    if (session && session.client === form.client_id) session.over = session.revoked = true
    response.writeHead(200).end()
  }
}
