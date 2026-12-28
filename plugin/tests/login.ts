// A sign-in server for MCP servers, for the tests. It is as strict as the specification, and
// writes down everything that a client does wrong. Tests can have it do what a hostile one does.

import { createHash, randomUUID } from "node:crypto"
import { createServer, type IncomingMessage, type ServerResponse } from "node:http"
import type { AddressInfo } from "node:net"

type Client = { secret?: string; method: string; backs: string[] }
type Code = { client: string; back: string; challenge: string; resource: string; scope: string }
/** One sign-in, with every token that it ever had. */
type SignedIn = { client: string; resource: string; access: Map<string, number>; refresh: string; before: Set<string>; isOver: boolean }
type Instead = (response: ServerResponse, request: IncomingMessage) => unknown

export class Login {
  url = ""
  /** What a client did wrong. */
  readonly mistakes: string[] = []
  readonly requests: { method: string; path: string; body: string; headers: IncomingMessage["headers"] }[] = []
  readonly clients = new Map<string, Client>()
  readonly signIns: SignedIn[] = []
  /** Every secret that it ever gave to anyone. */
  readonly secrets: string[] = []
  /** Does something else for the next request to this path. */
  readonly instead = new Map<string, Instead>()
  /** Changes what it says about itself. */
  about: Record<string, unknown> = {}
  /** Changes the answer that the browser takes back. */
  answer: (back: URL) => void = () => {}
  /** In seconds. */
  lasts: number | undefined = 3600
  readonly revoked: string[] = []
  private readonly codes = new Map<string, Code>()
  private readonly server = createServer((request, response) => void this.serve(request, response).catch(() => response.destroy()))

  static async start() {
    const one = new Login()
    await new Promise<void>((ready) => one.server.listen(0, "127.0.0.1", ready))
    one.url = `http://127.0.0.1:${(one.server.address() as AddressInfo).port}`
    return one
  }

  stop() {
    this.server.closeAllConnections()
    this.server.close()
  }

  /** Whether an MCP server lets someone in with this. */
  accepts = (header: string | undefined, resource: string) =>
    this.signIns.some((one) => {
      const until = one.access.get(/^Bearer (.+)$/.exec(header ?? "")?.[1] ?? "") ?? 0
      return !one.isOver && one.resource === resource && Date.now() < until
    })

  /** Has all access end now, without anyone hearing of it. */
  expire() {
    for (const { access } of this.signIns) for (const one of access.keys()) access.set(one, 0)
  }

  asked = (path: string) => this.requests.filter((one) => one.path === path)

  private async serve(request: IncomingMessage, response: ServerResponse) {
    let body = ""
    for await (const part of request) body += part
    const { method = "", headers } = request
    const url = new URL(request.url ?? "", this.url)
    this.requests.push({ method, path: url.pathname, body, headers })
    const instead = this.instead.get(url.pathname)
    if (instead) {
      this.instead.delete(url.pathname)
      return instead(response, request)
    }
    const say = (answer: object, status = 200) => response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(answer))
    const wrong = (what: string, error = "invalid_request") => {
      this.mistakes.push(what)
      say({ error, error_description: `Wrong: ${body}` }, 400)
    }
    if (url.pathname === "/.well-known/oauth-authorization-server")
      return say({
        issuer: this.url,
        authorization_endpoint: `${this.url}/authorize?theme=dark`,
        token_endpoint: `${this.url}/token`,
        registration_endpoint: `${this.url}/register`,
        revocation_endpoint: `${this.url}/revoke`,
        response_types_supported: ["code"],
        code_challenge_methods_supported: ["S256"],
        scopes_supported: ["read", "offline_access"],
        token_endpoint_auth_methods_supported: ["none", "client_secret_basic"],
        authorization_response_iss_parameter_supported: true,
        ...this.about,
      })
    if (url.pathname === "/register") return this.register(JSON.parse(body), say, wrong)
    if (url.pathname === "/authorize") return this.authorize(url.searchParams, response, wrong)
    if (method !== "POST" || headers["content-type"] !== "application/x-www-form-urlencoded") return response.writeHead(404).end()
    const form = new URLSearchParams(body)
    if (new Set(form.keys()).size !== [...form.keys()].length) return wrong("something is there twice")
    const id = this.clientIn(form, headers.authorization)
    if (!id) return wrong("another client", "invalid_client")
    if (url.pathname === "/token") return this.token(id, form, say, wrong)
    if (url.pathname !== "/revoke") return response.writeHead(404).end()
    const token = form.get("token") ?? ""
    this.revoked.push(token)
    for (const one of this.signIns) if (one.client === id && (one.refresh === token || one.access.has(token))) one.isOver = true
    response.writeHead(200).end()
  }

  private register(asked: Record<string, any>, say: (answer: object, status?: number) => unknown, wrong: (what: string) => unknown) {
    const { redirect_uris: backs, token_endpoint_auth_method: method, application_type: type, grant_types: grants } = asked
    const isHere = backs.length && backs.every((back: string) => ["127.0.0.1", "localhost"].includes(new URL(back).hostname))
    if (type !== "native" || !grants.includes("refresh_token") || !isHere) return wrong("a strange client")
    const id = randomUUID()
    const secret = method === "none" ? undefined : this.secret("client")
    this.clients.set(id, { method, backs, ...(secret ? { secret } : {}) })
    say({ ...asked, client_id: id, ...(secret ? { client_secret: secret } : {}) }, 201)
  }

  /** The page where the person signs in, which they always do at once. */
  private authorize(asked: URLSearchParams, response: ServerResponse, wrong: (what: string) => unknown) {
    const get = (name: string) => (asked.getAll(name).length === 1 ? asked.get(name)! : "")
    const [client, back, challenge, state, resource] = ["client_id", "redirect_uri", "code_challenge", "state", "resource"].map(get) as [string, string, string, string, string]
    if (!this.clients.get(client)?.backs.includes(back)) return wrong("another address to come back to")
    if (get("response_type") !== "code" || get("code_challenge_method") !== "S256" || challenge.length !== 43) return wrong("no PKCE")
    if (state.length < 20) return wrong("no state")
    if (!resource) return wrong("no resource")
    if (get("theme") !== "dark") return wrong("a changed address")
    const code = this.secret("code")
    this.codes.set(code, { client, back, challenge, resource, scope: get("scope") })
    const to = new URL(back)
    to.searchParams.set("code", code)
    to.searchParams.set("state", state)
    to.searchParams.set("iss", this.url)
    this.answer(to)
    response.writeHead(302, { location: to.href }).end()
  }

  private clientIn(form: URLSearchParams, header: string | undefined) {
    const [, basic] = /^Basic (.+)$/.exec(header ?? "") ?? []
    const [name, given] = basic ? Buffer.from(basic, "base64").toString().split(":").map(decodeURIComponent) : [form.get("client_id"), form.get("client_secret") ?? undefined]
    const { secret, method } = this.clients.get(name ?? "") ?? {}
    const used = basic ? "client_secret_basic" : given ? "client_secret_post" : "none"
    return used === method && given === secret ? name! : undefined
  }

  private token(client: string, form: URLSearchParams, say: (answer: object, status?: number) => unknown, wrong: (what: string, error?: string) => unknown) {
    const resource = form.get("resource")
    if (form.get("grant_type") === "authorization_code") {
      const code = form.get("code") ?? ""
      const known = this.codes.get(code)
      this.codes.delete(code)
      if (!known || known.client !== client) return wrong("another code", "invalid_grant")
      if (known.back !== form.get("redirect_uri")) return wrong("another address in the end", "invalid_grant")
      if (known.challenge !== createHash("sha256").update(form.get("code_verifier") ?? "").digest("base64url")) return wrong("another verifier", "invalid_grant")
      if (known.resource !== resource) return wrong("another resource", "invalid_target")
      const signedIn = { client, resource, access: new Map(), refresh: "", before: new Set<string>(), isOver: false }
      this.signIns.push(signedIn)
      return say(this.next(signedIn))
    }
    if (form.get("grant_type") !== "refresh_token") return wrong("a strange grant", "unsupported_grant_type")
    const refresh = form.get("refresh_token") ?? ""
    const again = this.signIns.find((one) => one.before.has(refresh))
    if (again) {
      // Someone else may have it.
      again.isOver = true
      return wrong("an old refresh token", "invalid_grant")
    }
    const signedIn = this.signIns.find((one) => one.refresh === refresh && one.client === client)
    // The owner of the account may have ended it, which is nobody's mistake.
    if (!signedIn || signedIn.isOver) return say({ error: "invalid_grant" }, 400)
    if (signedIn.resource !== resource) return wrong("another resource", "invalid_target")
    say(this.next(signedIn))
  }

  private next(signedIn: SignedIn) {
    if (signedIn.refresh) signedIn.before.add(signedIn.refresh)
    signedIn.refresh = this.secret("refresh")
    const access = this.secret("access")
    signedIn.access.set(access, Date.now() + (this.lasts ?? 3600) * 1000)
    return { access_token: access, token_type: "bearer", refresh_token: signedIn.refresh, ...(this.lasts === undefined ? {} : { expires_in: this.lasts }) }
  }

  private secret(kind: string) {
    const secret = `${kind}-${randomUUID()}`
    this.secrets.push(secret)
    return secret
  }
}
