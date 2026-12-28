// The MCP servers that the person set up in OpenCode, and what the swarm has to know before
// remote agents may use one. Their settings often have secrets, so they never leave this
// computer, and nothing here writes them down.

import type { Context } from "@opencode/plugin/tui/context"
import { createHash } from "node:crypto"
import { basename, isAbsolute, resolve } from "node:path"

import { isThisComputer } from "./server.ts"

/** One that OpenCode starts on this computer. */
export type Local = { command: string[]; environment: Record<string, string>; cwd?: string | undefined }
/** What people can say about a sign-in. Most need none of it. */
export type OAuth = {
  client_id?: string | undefined
  client_secret?: string | undefined
  scope?: string | undefined
  callback_port?: number | undefined
  redirect_uri?: string | undefined
  auth_server_metadata_url?: string | undefined
}
/** One at a web address. */
export type Web = {
  url: string
  headers: Record<string, string>
  /** How to sign in there, or `false` if it never wants that. */
  oauth?: OAuth | false | undefined
  /** Whose sign-in OpenCode sends there. */
  identity?: string | undefined
  protocol?: "legacy" | "auto" | "2026-07-28" | undefined
}
/** An MCP server in OpenCode's settings, with the file that it comes from. */
export type Configured = { name: string; file: string; is: Local | Web }

export const isWeb = (is: Local | Web): is is Web => "url" in is

/** Reads what counts in a folder. A project can replace a server that the person set up for
 * everything, so the last file with a name wins, as in OpenCode. */
export async function configured(client: Context["client"], directory: string): Promise<Configured[]> {
  const found = new Map<string, Configured>()
  for (const one of await client.config.get({ location: { directory } })) {
    if (one.type !== "document") continue
    for (const [name, server] of Object.entries(one.info.mcp?.servers ?? {})) {
      found.delete(name)
      if (server.disabled) continue
      const file = one.path ?? "OpenCode's settings"
      if (server.type !== "local") {
        const { url, headers, oauth, identity, protocol } = server
        found.set(name, { name, file, is: { url, headers: { ...headers }, oauth, identity, protocol } })
      } else if (server.command.length) {
        const { command, environment = {}, cwd } = server
        found.set(name, { name, file, is: { command: [...command], environment: { ...environment }, cwd } })
      }
    }
  }
  return [...found.values()]
}

/** Recognizes the same command or address with the same settings, without keeping them. */
export function markOf(is: Local | Web, salt: string) {
  const all = isWeb(is)
    ? [salt, "web", is.url, sorted(is.headers), is.oauth === false ? false : sorted(is.oauth ?? {}), is.identity ?? null]
    : [salt, is.command, sorted(is.environment), is.cwd ?? null]
  return createHash("sha256").update(JSON.stringify(all)).digest("hex")
}
const sorted = (all: object) => Object.entries(all).sort(([a], [b]) => (a < b ? -1 : 1))

/** Where it starts. */
export const folderOf = ({ cwd }: Local, directory: string) => resolve(directory, cwd ?? "")

/** Whether there is no other sign-in than what is in the settings. */
export const signsInItself = ({ headers, oauth }: Web) =>
  oauth === false || Object.keys(headers).some((name) => name.toLowerCase() === "authorization")

/** Why remote agents can't use a web address, if so. */
export function problemWith({ url, headers, identity, oauth }: Web) {
  if (!URL.canParse(url)) return "Its address in the settings isn't a web address."
  const { protocol, username, password } = new URL(url)
  if (protocol !== "https:" && !(protocol === "http:" && isThisComputer(url)))
    return "Its address doesn't start with https://, so others could read and change what goes there. Only an MCP server on this computer can do without."
  if (username || password) return "Its address has a name or a password in it. Put that in a header in OpenCode's settings instead."
  if (identity !== undefined) return "It uses one of your identities in OpenCode, and only OpenCode has the sign-in for that."
  const { redirect_uri: back } = oauth || {}
  if (back !== undefined && !(isThisComputer(back) && back.startsWith("http://")))
    return "Its redirect_uri in OpenCode's settings doesn't lead back to this computer."
  try {
    new Headers(headers)
  } catch {
    return "One of its headers in OpenCode's settings has characters that can't be sent."
  }
}

/** What changes nothing about whose browser and profile it is. Anything else may, such as
 * `--extension` or a file with more settings. */
const HARMLESS = new Set([
  "--block-service-workers",
  "--browser",
  "--caps",
  "--codegen",
  "--console-level",
  "--device",
  "--headless",
  "--ignore-https-errors",
  "--image-responses",
  "--isolated",
  "--mobile",
  "--no-sandbox",
  "--sandbox",
  "--snapshot-mode",
  "--timeout-action",
  "--timeout-navigation",
  "--user-agent",
  "--viewport-size",
])
const PACKAGE = /^@playwright\/mcp(@[\w.-]+)?$/

/**
 * Whether this is certainly Playwright with a browser of its own, so that `--isolated` gives it
 * an empty profile. `anywhere` says that it doesn't need its folder to start.
 */
export function playwright({ command, environment }: Local, inherited = process.env) {
  const [program = "", ...rest] = command
  if (program.includes("/") && !isAbsolute(program)) return
  let name = program
  if (/^(npx|bunx|pnpx|node|bun)$/.test(basename(program))) {
    while (/^(-y|--yes|x)$/.test(rest[0] ?? "")) rest.shift()
    name = rest.shift() ?? ""
  } else if (!/^(playwright-mcp|mcp-server-playwright)$/.test(basename(program))) return
  let anywhere = isAbsolute(name) || PACKAGE.test(name) || name === program
  if (/^playwright(@[\w.-]+)?$/.test(name) || (isAbsolute(name) && /\/playwright\/cli\.js$/.test(name))) {
    if (rest.shift() !== "mcp") return
    // A project may have its own version.
    anywhere = isAbsolute(name)
  } else if (name !== program && !PACKAGE.test(name) && !(isAbsolute(name) && /\/@playwright\/mcp\/cli\.js$/.test(name))) return
  const flags = rest.filter((one) => one.startsWith("-")).map((one) => one.split("=")[0]!)
  if (!flags.every((one) => HARMLESS.has(one))) return
  // It takes all of its flags from there too.
  if ([...Object.keys(environment), ...Object.keys(inherited)].some((one) => one.startsWith("PLAYWRIGHT_MCP_"))) return
  return { isolated: flags.includes("--isolated"), anywhere }
}

/** Not the author of a commit. */
const SECRET = /key|token|secret|passw|passphr|(^|_)(pass|pat)(_|$)|auth(?!or(?!i))|credential|cookie/i
/** The password in an address. */
const IN_ADDRESS = /:\/\/[^/\s:@]*:([^/\s@]+)@/g
/** Shorter ones would match by chance. */
const SHORTEST_SECRET = 6

/** What nobody would choose as a name. */
const RANDOM = /^(?=.*\d)(?=.*[a-z])[\w.~%=+-]{20,}$/i

/** What looks like a key in an address. Some services have them there. */
export function keysIn(address: string) {
  const { pathname, searchParams } = new URL(address)
  const named = [...searchParams].filter(([name, value]) => value && (SECRET.test(name) || RANDOM.test(value)))
  return [...pathname.split("/").filter((part) => RANDOM.test(part)), ...named.map(([, value]) => value)]
}

/** Everything that nobody else may see, also if a tool returns it: all values in the settings,
 * and what looks secret in the environment that MCP servers get from OpenCode. */
export function secretsOf(is: Local | Web, inherited = process.env) {
  if (isWeb(is)) {
    // Also without the "Bearer" in front.
    const sent = Object.values(is.headers).flatMap((value) => [value, value.replace(/^\S+\s+/, "")])
    const keys = keysIn(is.url).flatMap((key) => [key, encodeURIComponent(key)])
    const { client_secret: secret = "" } = is.oauth || {}
    return longEnough([...sent, ...keys, secret])
  }
  const { command, environment } = is
  const all = Object.values(environment)
  for (const [name, value = ""] of Object.entries(inherited)) {
    if (SECRET.test(name)) all.push(value)
    for (const [, password] of value.matchAll(IN_ADDRESS)) all.push(password!)
  }
  for (const [index, one] of command.entries()) {
    const [name = "", ...value] = one.split("=")
    if (!SECRET.test(name)) continue
    if (value.length) all.push(value.join("="))
    else if (name.startsWith("-") && command[index + 1]) all.push(command[index + 1]!)
  }
  return longEnough(all)
}

/** What to take out of something. The longest first, in case one is part of another. */
export const longEnough = (all: string[]) =>
  [...new Set(all)].filter((one) => one.length >= SHORTEST_SECRET).sort((a, b) => b.length - a.length)

/** Takes the secrets out of something that leaves this computer. */
export function without<T>(secrets: string[], value: T): T {
  if (typeof value === "string") return secrets.reduce((text: string, one) => text.replaceAll(one, "[secret]"), value) as T
  if (Array.isArray(value)) return value.map((one) => without(secrets, one)) as T
  if (typeof value !== "object" || value === null) return value
  return Object.fromEntries(Object.entries(value).map(([name, one]) => [without(secrets, name), without(secrets, one)])) as T
}
