// Finds out how to sign in to an MCP server at a web address, and gets a token for it, as in
// https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization
//
// The MCP server names the sign-in server, and that names its own addresses. Any of them can be
// hostile. So this only connects where both could be, only while the person signs in, never to
// their own network, and it stops wherever the specification says so.

import { createHash, randomBytes } from "node:crypto"
import { lookup } from "node:dns/promises"
import { BlockList, isIP, isIPv6 } from "node:net"

import { isUntrusted } from "./certificate.ts"
import type { OAuth, Web } from "./configured.ts"
import { exactly } from "./direct.ts"
import { Failure } from "./mcp.ts"
import { isThisComputer } from "./server.ts"
import { drop, textOf, type Wants } from "./web.ts"

const LONGEST_ANSWER = 10_000
const LARGEST_ANSWER = 1024 * 1024
/** Of an address, and of most other things. */
const LONGEST_TEXT = 2_000
const LONGEST_HOST = 253
const NAME = "OpenCode Swarm"
/** A port that people can enter where they register a client by hand. */
export const EXAMPLE_PORT = 8765

type Method = "none" | "client_secret_basic" | "client_secret_post"
/** Who the sign-in server thinks we are. Only means something there. */
export type Client = { id: string; secret?: string | undefined; method: Method }
export type Tokens = { access: string; refresh?: string | undefined; /** In milliseconds. */ lasts?: number | undefined }
/** Where to sign in, after everything about it was checked. */
export type SignInServer = {
  issuer: string
  /** What the token is for. */
  resource: string
  scope?: string | undefined
  page: string
  token: string
  register?: string | undefined
  revoke?: string | undefined
  /** Whether its answers always say who gave them. */
  namesItself: boolean
  methods?: string[] | undefined
  near: Near
}
/** Where the MCP server is. Only one that is here may name others here. */
export type Near = { computer: boolean; network: boolean }

/** The sign-in server refused something, with a short reason that is safe to show. */
export class NotAllowed extends Failure {
  readonly reason: string | undefined
  constructor(message: string, reason?: string) {
    super(message)
    this.reason = reason
  }
}

/** Addresses that others on the internet can't reach, or that mean something else. */
const PRIVATE = new BlockList()
for (const [net, bits] of [
  ["0.0.0.0", 8], ["10.0.0.0", 8], ["100.64.0.0", 10], ["127.0.0.0", 8], ["169.254.0.0", 16], ["172.16.0.0", 12],
  ["192.0.0.0", 24], ["192.168.0.0", 16], ["198.18.0.0", 15], ["224.0.0.0", 4], ["240.0.0.0", 4],
] as const) {
  PRIVATE.addSubnet(net, bits, "ipv4")
  // The same in forms of the newer kind.
  PRIVATE.addSubnet(`::ffff:${net}`, 96 + bits, "ipv6")
  PRIVATE.addSubnet(`64:ff9b::${net}`, 96 + bits, "ipv6")
}
for (const [net, bits] of [["::", 127], ["64:ff9b:1::", 48], ["2002::", 16], ["fc00::", 7], ["fe80::", 10], ["fec0::", 10], ["ff00::", 8]] as const) PRIVATE.addSubnet(net, bits, "ipv6")

export const isPrivate = (ip: string) => PRIVATE.check(ip, isIPv6(ip) ? "ipv6" : "ipv4")

async function isInNetwork(address: URL) {
  const host = address.hostname.replace(/^\[|\]$/g, "")
  if (isIP(host)) return isPrivate(host)
  if (host === "localhost" || host.endsWith(".localhost")) return true
  // Without an answer here, only a proxy could know the name, and nothing reaches this network.
  const all = await lookup(host, { all: true }).catch(() => [])
  return all.some(({ address }) => isPrivate(address))
}

export const nearOf = async (url: string): Promise<Near> => ({ computer: isThisComputer(url), network: await isInNetwork(new URL(url)) })

/** Lets through only addresses that the MCP server may name. Everything here goes through this. */
async function allowed(address: unknown, near: Near): Promise<string> {
  const url = isText(address) ? URL.parse(address) : null
  const isSafe = url && url.hostname.length <= LONGEST_HOST && (url.protocol === "https:" || (url.protocol === "http:" && near.computer && isThisComputer(url.href)))
  if (!isSafe || url.username || url.password || url.hash) throw new Failure("Its sign-in names an address that isn't a safe one, so nothing was sent there.")
  if (!near.network && (await isInNetwork(url)))
    throw new Failure(`Its sign-in leads to an address in your own network (${url.origin}), and it isn't there itself. Nothing was sent there.`)
  return url.href
}

type Json = Record<string, unknown>

/** Asks for JSON. Its answer is nothing if that is something else, or leads to another address. */
async function ask(address: string, init: RequestInit = {}): Promise<{ status: number; answer: Json | undefined }> {
  const { origin } = new URL(address)
  const headers = new Headers(init.headers)
  headers.set("accept", "application/json")
  try {
    const response = await exactly(address, { ...init, headers, signal: AbortSignal.timeout(LONGEST_ANSWER) })
    const { status } = response
    if (status >= 300 && status < 400) {
      drop(response)
      return { status, answer: undefined }
    }
    const text = await textOf(response, LARGEST_ANSWER)
    try {
      const answer = JSON.parse(text)
      return { status, answer: typeof answer === "object" && answer !== null && !Array.isArray(answer) ? answer : undefined }
    } catch {
      return { status, answer: undefined }
    }
  } catch (error) {
    if (error instanceof Failure) throw error
    if (isUntrusted(error)) throw new Failure(`This device doesn't trust the certificate of ${origin}, which its sign-in needs.`)
    throw new Failure(`This device can't get an answer from ${origin}, which its sign-in needs. Try again later.`)
  }
}

const isText = (value: unknown, longest = LONGEST_TEXT): value is string =>
  typeof value === "string" && value.length <= longest && /^[\x20-\x7e]+$/.test(value)
const textsIn = (value: unknown) => (Array.isArray(value) ? value.filter((one) => isText(one)) : undefined)

/** Finds the sign-in server of an MCP server, and everything that signing in needs. */
export async function findSignIn(web: Web, wants: Wants, near?: Near): Promise<SignInServer> {
  near ??= await nearOf(web.url)
  const { auth_server_metadata_url: known, scope } = web.oauth || {}
  // Whatever the person names in the settings may be in their own network.
  if (known && URL.canParse(known)) near = { ...near, network: near.network || (await isInNetwork(new URL(known))) }
  const url = new URL(web.url)
  const resource = known ? undefined : await resourceOf(url, wants)
  // Those from before MCP servers named one are their own.
  const issuer = resource?.issuer ?? url.origin
  const about = known ? await metadataAt(await allowed(known, near)) : await metadataOf(issuer, near)
  const { code_challenge_methods_supported: challenges } = about
  if (!textsIn(challenges)?.includes("S256"))
    throw new Failure("Its sign-in server doesn't say that it protects sign-ins as MCP needs it (PKCE with S256), so this stops here.")
  const optional = async (address: unknown) => (address === undefined || address === null ? undefined : allowed(address, near))
  const [page, token] = [await allowed(about.authorization_endpoint, near), await allowed(about.token_endpoint, near)]
  const all = textsIn(about.scopes_supported) ?? []
  const wanted = scope ?? wants.scope ?? resource?.scopes?.join(" ")
  return {
    issuer: about.issuer as string,
    // Without its query, which may have a key in it.
    resource: resource?.is ?? `${url.origin}${url.pathname === "/" ? "" : url.pathname}`,
    // Then it doesn't have to be done again soon.
    scope: wanted && isText(wanted) ? [...new Set([...wanted.split(" "), ...(all.includes("offline_access") ? ["offline_access"] : [])])].filter(Boolean).join(" ") : undefined,
    page,
    token,
    register: await optional(about.registration_endpoint),
    revoke: await optional(about.revocation_endpoint),
    namesItself: about.authorization_response_iss_parameter_supported === true,
    methods: textsIn(about.token_endpoint_auth_methods_supported),
    near,
  }
}

/** What the MCP server says about itself: https://datatracker.ietf.org/doc/html/rfc9728 */
async function resourceOf(url: URL, { metadata }: Wants) {
  const usual = `${url.origin}/.well-known/oauth-protected-resource`
  const all = metadata ? [metadata] : [...(url.pathname === "/" ? [] : [usual + url.pathname]), usual]
  for (const address of all) {
    // The person chose this address, so it needs no other check. Any other one could be anywhere.
    if (URL.parse(address)?.origin !== url.origin) throw new Failure("It wants you to look for its sign-in at another address, so nothing was sent there.")
    const { status, answer } = await ask(address)
    if (status !== 200 || !answer) continue
    const { resource, authorization_servers: servers, scopes_supported: scopes } = answer
    if (!covers(resource, url)) throw new Failure("It asks for a sign-in that is for something else, so this stops here.")
    const [issuer] = textsIn(servers) ?? []
    if (!issuer) throw new Failure("It doesn't say where to sign in.")
    return { is: resource as string, issuer, scopes: textsIn(scopes) }
  }
  if (metadata) throw new Failure("It doesn't say where to sign in.")
  return undefined
}

/** Whether a token for this is one for the MCP server. Otherwise it could get one for another. */
function covers(resource: unknown, { origin, pathname }: URL) {
  const url = isText(resource) ? URL.parse(resource) : null
  const folder = (path: string) => (path.endsWith("/") ? path : `${path}/`)
  return Boolean(url && url.origin === origin && !url.hash && !url.search && folder(pathname).startsWith(folder(url.pathname)))
}

/** Where a sign-in server may say about itself, in this order. */
function placesOf(issuer: string) {
  const { origin, pathname } = new URL(issuer)
  const path = pathname.replace(/\/$/, "")
  const [oauth, openid] = ["/.well-known/oauth-authorization-server", "/.well-known/openid-configuration"]
  return path ? [origin + oauth + path, origin + openid + path, origin + path + openid] : [origin + oauth, origin + openid]
}

async function metadataOf(issuer: string, near: Near) {
  await allowed(issuer, near)
  for (const place of placesOf(issuer)) {
    const { status, answer } = await ask(place)
    if (status !== 200 || !answer) continue
    // Else it could pretend to be another one.
    if (answer.issuer !== issuer) throw new Failure(`${new URL(issuer).origin} says that it is another sign-in server, so this stops here.`)
    return answer
  }
  throw new Failure(`${new URL(issuer).origin} doesn't say how to sign in there.`)
}

/** The same from an address in the settings. */
async function metadataAt(place: string) {
  const { status, answer } = await ask(place)
  if (status !== 200 || !answer) throw new Failure("There is nothing about a sign-in at the auth_server_metadata_url in OpenCode's settings.")
  const { issuer } = answer
  if (!isText(issuer) || !URL.canParse(issuer) || !placesOf(issuer).includes(place))
    throw new Failure("What is at the auth_server_metadata_url in OpenCode's settings is about another sign-in server.")
  return answer
}

/** The address that the browser comes back to. The same as OpenCode's, in case someone registered that. */
export const backTo = ({ redirect_uri: back }: OAuth, port: number) => back ?? `http://127.0.0.1:${port}/callback`
/** The port for it, or 0 for any. */
export const portOf = ({ redirect_uri: back, callback_port: port }: OAuth) => (back ? Number(new URL(back).port || 80) : (port ?? 0))

/** Uses the client in the settings, or registers a new one: https://datatracker.ietf.org/doc/html/rfc7591 */
export async function clientFor(server: SignInServer, { client_id: id, client_secret: secret }: OAuth, back: string, where: { name: string; file: string }): Promise<Client> {
  const { methods, register } = server
  const known = methods ?? ["client_secret_basic"]
  const withSecret = known.includes("client_secret_basic") ? "client_secret_basic" : "client_secret_post"
  if (id) return { id, secret, method: secret ? withSecret : "none" }
  const byHand =
    `${new URL(server.issuer).origin} doesn't let OpenCode Swarm register itself. Register an app there yourself, with this ` +
    `redirect address:\n\nhttp://127.0.0.1:${EXAMPLE_PORT}/callback\n\nThen add this to “${where.name}” in ${where.file}, with the ` +
    `ID that you got:\n\n"oauth": { "client_id": "…", "callback_port": ${EXAMPLE_PORT} }\n\nIf you also got a secret, add it there as ` +
    `"client_secret". Then run /swarm-share again.`
  if (!register) throw new Failure(byHand)
  const wanted: Method = !methods || methods.includes("none") ? "none" : withSecret
  const about = {
    client_name: NAME,
    application_type: "native",
    redirect_uris: [back],
    grant_types: ["authorization_code", "refresh_token"],
    response_types: ["code"],
    token_endpoint_auth_method: wanted,
    ...(server.scope ? { scope: server.scope } : {}),
  }
  const { status, answer } = await ask(register, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(about) })
  if (status === 401 || status === 403) throw new Failure(byHand)
  if ((status !== 201 && status !== 200) || !answer) throw refusal("Its sign-in server didn't register OpenCode Swarm", status, answer)
  const { client_id: given, client_secret: also, token_endpoint_auth_method: method = wanted } = answer
  const isKnown = method === "none" || method === "client_secret_basic" || method === "client_secret_post"
  if (!isText(given) || !isKnown || (method !== "none" && !isText(also))) throw new Failure("Its sign-in server registered OpenCode Swarm in a way that it can't use.")
  return { id: given, secret: method === "none" ? undefined : (also as string), method }
}

/** What only this OpenCode knows about one sign-in. */
export type Going = { state: string; verifier: string; back: string }
const random = () => randomBytes(32).toString("base64url")
export const begin = (back: string): Going => ({ state: random(), verifier: random(), back })

/** The page where the person signs in. */
export function linkTo({ page, scope, resource }: SignInServer, client: Client, { state, verifier, back }: Going) {
  const link = new URL(page)
  const all = {
    response_type: "code",
    client_id: client.id,
    redirect_uri: back,
    state,
    code_challenge: createHash("sha256").update(verifier).digest("base64url"),
    code_challenge_method: "S256",
    resource,
    ...(scope ? { scope } : {}),
    // Else some don't let it be renewed.
    ...(scope?.split(" ").includes("offline_access") ? { prompt: "consent" } : {}),
  }
  for (const [name, value] of Object.entries(all)) link.searchParams.set(name, value)
  return link.href
}

/** Checks the address that the browser came back to, and exchanges the code in it. */
export async function finish(server: SignInServer, client: Client, going: Going, address: string): Promise<Tokens> {
  const said = URL.parse(address)?.searchParams
  const one = (name: string) => {
    const all = said?.getAll(name) ?? []
    return all.length === 1 ? all[0] : undefined
  }
  if (one("state") !== going.state) throw new Failure("This is the answer to another sign-in, so nothing was done with it.")
  // Who gave the answer comes before anything else in it: https://datatracker.ietf.org/doc/html/rfc9207
  const isMissing = !said!.has("iss")
  if (isMissing ? server.namesItself : one("iss") !== server.issuer)
    throw new Failure("The answer comes from another sign-in server than the one that you chose, so nothing was done with it.")
  if (said!.has("error")) {
    const reason = short(one("error"))
    throw new NotAllowed(reason === "access_denied" ? "The sign-in was refused or cancelled on that page." : `Its sign-in server refused this${reason ? ` (${reason})` : ""}.`, reason)
  }
  const code = one("code")
  if (!code) throw new Failure("The answer of the sign-in server has no code in it.")
  return tokensFrom(server, client, { grant_type: "authorization_code", code, redirect_uri: going.back, code_verifier: going.verifier })
}

type Ends = Pick<SignInServer, "token" | "revoke" | "resource" | "near">

/** Gets new tokens. The old refresh token doesn't work any more then. */
export async function renew(server: Ends, client: Client, refresh: string) {
  // Its name may lead somewhere else by now.
  await allowed(server.token, server.near)
  return tokensFrom(server, client, { grant_type: "refresh_token", refresh_token: refresh })
}

/** Ends a sign-in, if its server offers that: https://datatracker.ietf.org/doc/html/rfc7009 */
export async function revoke(server: Ends, client: Client, { access, refresh }: Partial<Tokens>) {
  const token = refresh ?? access
  if (!server.revoke || !token) return
  await allowed(server.revoke, server.near)
  await post(server.revoke, client, { token, token_type_hint: refresh ? "refresh_token" : "access_token" })
}

function post(address: string, { id, secret = "", method }: Client, form: Record<string, string>) {
  const headers: Record<string, string> = { "content-type": "application/x-www-form-urlencoded" }
  const body = new URLSearchParams(form)
  if (method === "client_secret_basic") headers.authorization = `Basic ${Buffer.from([id, secret].map(encodeURIComponent).join(":")).toString("base64")}`
  else body.set("client_id", id)
  if (method === "client_secret_post") body.set("client_secret", secret)
  return ask(address, { method: "POST", headers, body: body.toString() })
}

async function tokensFrom({ token, resource }: Ends, client: Client, form: Record<string, string>): Promise<Tokens> {
  const { status, answer } = await post(token, client, { ...form, resource })
  if (status !== 200 || !answer) throw refusal("Its sign-in server gave no access", status, answer)
  const { access_token: access, token_type: type, refresh_token: refresh, expires_in: seconds } = answer
  const isToken = (value: unknown): value is string => isText(value, 16_000) && !value.includes(" ")
  if (!isToken(access) || typeof type !== "string" || type.toLowerCase() !== "bearer") throw new Failure("Its sign-in server gave an access that OpenCode can't use.")
  const lasts = Number(seconds)
  return { access, refresh: isToken(refresh) ? refresh : undefined, lasts: seconds !== undefined && lasts >= 0 && lasts < 1e9 ? lasts * 1_000 : undefined }
}

/** Never what it says in its own words, because that could have a token or a code in it. */
const short = (reason: unknown) => (typeof reason === "string" && /^[a-z_]{1,50}$/.test(reason) ? reason : undefined)
function refusal(what: string, status: number, answer: Json | undefined) {
  const reason = short(answer?.error)
  return new NotAllowed(`${what} (${reason ?? status}).`, status < 500 ? reason : undefined)
}
