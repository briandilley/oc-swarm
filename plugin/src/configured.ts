// The MCP servers that the person set up in OpenCode, and what the swarm has to know before
// remote agents may use one. Their settings often have secrets, so they never leave this
// computer, and nothing here writes them down.

import type { Context } from "@opencode/plugin/tui/context"
import { createHash } from "node:crypto"
import { basename, isAbsolute, resolve } from "node:path"

/** An MCP server in OpenCode's settings, with the file that it comes from. */
export type Configured = {
  name: string
  file: string
  /** Missing if it isn't on this computer. */
  local?: { command: string[]; environment: Record<string, string>; cwd?: string | undefined }
}

/** One at a web address. */
export type Web = {
  url: string
  headers: Record<string, string>
  /** `false` if it never wants a sign-in. */
  oauth?: object | false | undefined
  /** Whose sign-in OpenCode sends there. */
  identity?: string | undefined
  protocol?: "legacy" | "auto" | "2026-07-28" | undefined
}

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
      if (server.type !== "local") found.set(name, { name, file })
      else if (server.command.length) {
        const { command, environment = {}, cwd } = server
        found.set(name, { name, file, local: { command: [...command], environment: { ...environment }, cwd } })
      }
    }
  }
  return [...found.values()]
}

/** Recognizes the same command with the same settings, without keeping them. */
export const markOf = ({ command, environment, cwd }: NonNullable<Configured["local"]>, salt: string) =>
  createHash("sha256")
    .update(JSON.stringify([salt, command, Object.entries(environment).sort(([a], [b]) => (a < b ? -1 : 1)), cwd ?? null]))
    .digest("hex")

/** Where it starts. */
export const folderOf = ({ cwd }: NonNullable<Configured["local"]>, directory: string) => resolve(directory, cwd ?? "")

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
export function playwright({ command, environment }: NonNullable<Configured["local"]>, inherited = process.env) {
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

/** Everything that nobody else may see, also if a tool returns it: all values in the settings,
 * and what looks secret in the environment that MCP servers get from OpenCode. */
export function secretsOf({ command, environment }: NonNullable<Configured["local"]>, inherited = process.env) {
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
  // The longest first, in case one is part of another.
  return [...new Set(all)].filter((one) => one.length >= SHORTEST_SECRET).sort((a, b) => b.length - a.length)
}

/** Takes the secrets out of something that leaves this computer. */
export function without<T>(secrets: string[], value: T): T {
  if (typeof value === "string") return secrets.reduce((text: string, one) => text.replaceAll(one, "[secret]"), value) as T
  if (Array.isArray(value)) return value.map((one) => without(secrets, one)) as T
  if (typeof value !== "object" || value === null) return value
  return Object.fromEntries(Object.entries(value).map(([name, one]) => [without(secrets, name), without(secrets, one)])) as T
}
