// Which version of the swarm this plugin is from. In a copy of the repository, its script `version` knows that. If
// OpenCode installed the plugin, there is no Git around it. A package from npm has the number, and for one from Git, npm
// wrote down the commit.

import { execFile } from "node:child_process"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"

const top = fileURLToPath(new URL("../..", import.meta.url)).replace(/[\\/]$/, "")
const PATIENCE = 5_000
/** For everything that comes from the repository's host, or from npm. */
const PATIENCE_FOR_COMMITS = 15_000
/** What `./update` takes. A server could also have changes that nobody else can get. */
const CAN_BE_FETCHED = /^\d+\.\d+\.\d+(-beta\.\d+)?(\+(\d+\.)?[0-9a-f]{8,40})?$/
/** As in the plugin's `package.json`, for everyone who has it from Git. */
const NAME_IN_GIT = "swarm-plugin"
/** What `npm/pack.mjs` calls it. */
const NAME = "oc-swarm"
/** The maintainers decide what is on these. Anyone's commit can be at the same address, from a pull request. */
const CHECKED = ["main", "develop"]
/** What comes out without a version, as in the script `version`. */
export const NO_CODE = [
  ":(exclude)docs",
  ":(exclude)site",
  ":(exclude,glob)**/*.md",
  ":(exclude)LICENSE",
  ":(exclude)web/pictures",
  ":(exclude)plugin/pictures",
  ":(exclude).agents",
  ":(exclude).claude",
  ":(exclude)skills-lock.json",
  ":(exclude).gitignore",
]

export type Versions = {
  /** Missing on older servers. */
  server?: string
  /** Missing where there is no Git, and in copies that didn't come from there. */
  here?: string
  /** What gives the plugin the version of its server, if it has another one. */
  update?: string
  /** The plugin is from npm, which doesn't have the server's version. */
  isMissing?: true
  /** The person did that already, but OpenCode missed it. */
  isMissed?: true
}

/** Runs a program, and says nothing if that doesn't work. */
const run = (program: string, args: string[], timeout = PATIENCE) =>
  new Promise<string | undefined>((done) => {
    // Nobody could answer Git's questions here.
    const env = { ...process.env, GIT_TERMINAL_PROMPT: "0", GIT_SSH_COMMAND: "ssh -oBatchMode=yes", LC_ALL: "C" }
    // A list of all commits can be long.
    const options = { timeout, windowsHide: true, env, maxBuffer: Number.POSITIVE_INFINITY }
    execFile(program, args, options, (error, text) => done(error ? undefined : text.trim()))
  })

/** Something that people can copy into a terminal. */
const quoted = (path: string) => (/^[\w./-]+$/.test(path) ? path : `'${path.replaceAll("'", `'\\''`)}'`)

type Around = {
  /** What the plugin's folder is in. */
  folder?: string
  /** A folder that OpenCode has open. */
  open?: string
  /** Asks OpenCode by which name it knows this plugin, such as `oc-swarm@latest`. */
  target?: () => Promise<string | undefined>
  /** Whether OpenCode's settings have a plugin that OpenCode doesn't know of. */
  misses?: (plugin: string) => Promise<boolean>
}

export async function versionsWith(server: string | undefined, around: Around = {}): Promise<Versions> {
  const { folder = top } = around
  const found = await installed(folder)
  if (found) return "commit" in found ? versionsOf(found, server, around) : published(found, server, around)
  const said = await run("/bin/sh", [`${folder}/version`])
  const here = said === "unknown" ? undefined : said
  if (!server || !here || !CAN_BE_FETCHED.test(server)) return { server, here }
  // A stable version and the beta that it was are the same source with two names.
  const isSame = (await run("/bin/sh", [`${folder}/version`, "--is", server])) !== undefined
  return { server, here, ...(!isSame && { update: `${quoted(`${folder}/update`)} ${server} && opencode service restart` }) }
}

/** `from` is what the person gave to `opencode plugin add`, so OpenCode knows the plugin by it. */
type FromGit = { from: string; commit: string }
/** `registry` is where npm has the package from, usually `https://registry.npmjs.org`. */
type FromNpm = { version: string; registry: string }

async function installed(folder: string): Promise<FromGit | FromNpm | undefined> {
  const read = async (name: string) => JSON.parse(await readFile(join(folder, "..", name), "utf8"))
  try {
    const got = await read("package-lock.json")
    // When OpenCode updates a package of npm by itself, it leaves only the other file, which says the same.
    const { dependencies } = await read("package.json").catch(() => got.packages[""])
    const name = NAME in dependencies ? NAME : NAME_IN_GIT
    const from = dependencies[name]
    const { resolved, version } = got.packages[`node_modules/${name}`]
    const [, registry] = new RegExp(`^(https?://.+)/${NAME}/-/[^/]+\\.tgz$`).exec(resolved) ?? []
    if (registry && typeof version === "string") return { version, registry }
    const [, commit] = /#([0-9a-f]{40,64})(?=::|$)/.exec(resolved) ?? []
    return typeof from === "string" && commit ? { from, commit } : undefined
  } catch {
    // The usual case for a copy of the repository.
    return
  }
}

/** What npm says about all versions of a package. */
type Published = { "dist-tags"?: Record<string, string>; versions?: Record<string, { gitHead?: string }> }

async function published({ version, registry }: FromNpm, server: string | undefined, around: Around): Promise<Versions> {
  const { open = process.cwd(), target } = around
  const same = { server, here: version }
  if (!server || server === version || !CAN_BE_FETCHED.test(server)) return same
  const all = await fetch(`${registry}/${NAME}`, { signal: AbortSignal.timeout(PATIENCE_FOR_COMMITS) })
    .then((answer) => (answer.ok ? (answer.json() as Promise<Published>) : undefined))
    .catch(() => undefined)
  if (!all) return same
  // Only versions that the maintainers published are there. The server doesn't get to choose what people run.
  const wanted = all.versions?.[server]
  if (!wanted) return { ...same, isMissing: true }
  // A stable version and the beta that it was are the same commit with two names.
  if (wanted.gitHead && wanted.gitHead === all.versions?.[version]?.gitHead) return same
  const from = await target?.().catch(() => undefined)
  const [, follows] = from === NAME ? [, "latest"] : (from?.split(`${NAME}@`) ?? [])
  // Whoever follows a tag goes on doing so if that is enough. See below for the folder.
  if (from && follows && all["dist-tags"]?.[follows] === server)
    return { ...same, update: `cd ${quoted(open)} && opencode plugin update ${quoted(from)}` }
  // This takes the place of the plugin's line in the settings.
  return { ...same, ...(await unlessMissed(around, `${NAME}@${server}`, `opencode plugin add ${NAME}@${server}`)) }
}

/** OpenCode learns from a change of its settings that there is another plugin, and can miss that. The same command does
 * nothing then, because the settings have the plugin already. */
const unlessMissed = async ({ misses }: Around, plugin: string, update: string): Promise<Versions> =>
  (await misses?.(plugin).catch(() => false)) ? { isMissed: true } : { update }

async function versionsOf({ from, commit }: FromGit, server: string | undefined, around: Around): Promise<Versions> {
  const { open = process.cwd() } = around
  const [address = "", more = ""] = from.split("#")
  const canBeFetched = server !== undefined && CAN_BE_FETCHED.test(server)
  const hash = canBeFetched ? /[0-9a-f]+$/.exec(server.split("+")[1] ?? "")?.[0] : undefined
  if (hash && commit.startsWith(hash)) return { server, here: server }
  const unnamed = { server, here: `commit ${commit.slice(0, 8)}` }
  if (!address.startsWith("git+")) return unnamed

  const folder = await mkdtemp(join(tmpdir(), "oc-swarm-versions-"))
  const git = (...args: string[]) => run("git", ["--git-dir", folder, ...args])
  const commitOf = (name: string) => git("rev-parse", "--verify", "-q", `${name}^{commit}`)
  try {
    // Only the commits and their names, without any files.
    const clone = ["clone", "-q", "--bare", "--filter=tree:0", "--", address.slice(4), folder]
    if ((await run("git", clone, PATIENCE_FOR_COMMITS)) === undefined) return unnamed
    const here = await nameOf(commit, git, (one) => sameCode(folder, one, commit))
    if (!here) return unnamed
    if (!canBeFetched) return { server, here }
    const target = await commitOf(hash ?? `refs/tags/v${server}`)
    if (target === commit || (target && (await sameCode(folder, target, commit)))) return { server, here }
    const checks = CHECKED.map((branch) => git("merge-base", "--is-ancestor", target ?? "", `refs/heads/${branch}`))
    // The server doesn't get to choose what people run.
    if (!target || (await Promise.all(checks)).every((one) => one === undefined)) return { server, here }

    const follows = more.split("::").find((part) => part && !part.includes(":"))
    if ((await commitOf(follows ? `refs/heads/${follows}` : "HEAD")) === target)
      // OpenCode only knows its plugins in a folder that it has open. Elsewhere, it says that there is nothing to update.
      return { server, here, update: `cd ${quoted(open)} && opencode plugin update ${quoted(from)}` }
    const wanted = `${address}#${hash ? target : `v${server}`}::path:plugin`
    // In this order, so that the old one stays if the new one can't be fetched.
    const update = `opencode plugin add ${quoted(wanted)} && opencode plugin remove ${quoted(from)}`
    return { server, here, ...(await unlessMissed(around, wanted, update)) }
  } finally {
    await rm(folder, { recursive: true, force: true })
  }
}

/** Git gets the few folders that differ, which the copy without files doesn't have. */
const sameCode = async (folder: string, one: string, other: string) =>
  (await run("git", ["--git-dir", folder, "diff", "--quiet", one, other, "--", ".", ...NO_CODE], PATIENCE_FOR_COMMITS)) !== undefined

type Ask = (...args: string[]) => Promise<string | undefined>

/** What the script `version` would say in a copy with this commit. */
async function nameOf(commit: string, git: Ask, runsTheSame: (one: string) => Promise<boolean>) {
  const short = await git("rev-parse", "--verify", "-q", "--short=8", `${commit}^{commit}`)
  if (!short) return
  const found = await nearest(commit, git)
  if (!found) return `0.0.0+${short}`
  const { version, since } = found
  return since === 0 || (await runsTheSame(`refs/tags/v${version}`)) ? version : `${version}+${since}.${short}`
}

/** The same as `nearest` in the script `version`, which says why this doesn't ask `git describe`. */
async function nearest(commit: string, git: Ask) {
  const format = "--format=%(objecttype) %(*objectname) %(refname:strip=2)"
  const [commits, tags] = await Promise.all([
    git("rev-list", "--parents", commit),
    git("-c", "versionsort.suffix=-", "for-each-ref", "--sort=-version:refname", format, "refs/tags/v[0-9]*"),
  ])
  if (!commits || !tags) return
  const parents = new Map<string, string[]>()
  for (const line of commits.split("\n")) {
    const [one = "", ...more] = line.split(" ")
    parents.set(one, more)
  }
  const names = new Map<string, string>()
  for (const line of tags.split("\n")) {
    const [type, at = "", tag = ""] = line.split(" ")
    if (type !== "tag" || !parents.has(at)) continue
    // One commit can be a beta and the stable version that came of it.
    if (!names.has(at) || (names.get(at)?.includes("-") && !tag.includes("-"))) names.set(at, tag.slice(1))
  }
  const older = new Set<string>()
  let found: { version: string; since: number } | undefined
  for (const [at, version] of names) {
    if (older.has(at)) continue
    const all = new Set([at])
    // This also gets to what is added meanwhile.
    for (const one of all) for (const parent of parents.get(one) ?? []) all.add(parent)
    for (const one of all) older.add(one)
    const since = parents.size - all.size
    if (!found || since < found.since) found = { version, since }
  }
  return found
}
