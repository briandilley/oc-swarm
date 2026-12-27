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

const secret = (kind) => `${kind}-${SECRET}-${randomUUID()}`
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
  /** What happens instead of an answer, by path. "lost" does the work, but never answers. */
  trouble = {}
  /** Whether the same account gets the same client again. OpenAI doesn't say if it does. */
  knowsClients = false
  /** Whether a renewal leaves what renews it as it is, and doesn't send it again. */
  keepsRefresh = false
  /** Whether this repeats secrets when it refuses something. */
  repeats = false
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
    // Like the worker's proxy, but only for this.
    this.proxy = http.createServer((_, response) => response.writeHead(403).end())
    this.proxy.on("connect", ({ url }, socket) => {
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
  signIn(address, account, { scope = SCOPE, declines = false } = {}) {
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
    back.searchParams.set("state", state)
    if (declines) {
      back.searchParams.set("error", "access_denied")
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
    const body = Buffer.concat(parts).toString()
    const path = request.url
    const isForm = request.headers["content-type"]?.startsWith("application/x-www-form-urlencoded")
    const form = isForm ? Object.fromEntries(new URLSearchParams(body)) : undefined
    this.requests.push({ path, form, body, headers: request.headers })
    const trouble = this.trouble[path]
    if (typeof trouble === "number") return json(response, trouble, { detail: "Try again later" })
    if (trouble === "away") return request.socket.destroy()
    if (trouble === "lost") response = { writeHead: () => ({ end: () => request.socket.destroy() }) }
    const host = request.headers.host
    if (host === "auth.openai.com" && path === "/api/accounts/oauth/token") return this.token(form, response)
    if (host === "auth.openai.com" && path === "/api/accounts/oauth/revoke") return this.revoke(form, response)
    if (host === "auth.openai.com" && path === "/.well-known/jwks.json") return json(response, 200, this.keys)
    if (host === "api.openai.com" && path === "/v1/models") {
      if (!this.whose(request)) return json(response, 401, { detail: "Unauthorized" })
      return json(response, 200, { models: MODELS })
    }
    json(response, 404, { error: { message: `${host} has no ${path}` } })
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
        Object.assign(old, { access: secret("access"), until: Date.now() + this.lifetime * 1000 })
        return json(response, 200, { access_token: old.access, token_type: "Bearer", expires_in: this.lifetime })
      }
      old.over = true
      return json(response, 200, this.issue(old))
    }
    const { client, account, scope, asked } = this.codes.get(form.code) ?? {}
    this.codes.delete(form.code)
    const challenge = createHash("sha256").update(form.code_verifier ?? "").digest("base64url")
    if (!client || client !== form.client_id || challenge !== asked.code_challenge) return refuse("invalid_grant")
    if (form.redirect_uri !== asked.redirect_uri) return refuse("invalid_grant")
    const token = new SignJWT({ nonce: asked.nonce, email: account.email, name: "Riley", secret: SECRET, ...this.claims })
      .setProtectedHeader({ alg: "RS256", kid: "one" })
      .setIssuer(ISSUER)
      .setAudience(this.claims.aud ?? client)
      .setSubject(account.sub)
      .setIssuedAt()
      .setExpirationTime("1h")
    const id_token = await token.sign(this.claims.forged ? this.wrongKey : this.key)
    json(response, 200, { ...this.issue({ client, account, scope }), id_token })
  }

  issue({ client, account, scope }) {
    const access = secret("access")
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
