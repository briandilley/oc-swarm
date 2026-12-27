// What a remote agent could start from: the Git repository that the person works in. This
// only reads what is on this computer, and never contacts the Git host.
//
// Someone else may have written the repository's settings, and Git runs programs that they
// name, even to look for changes. So nothing here may do that.

import { execFile } from "node:child_process"
import { homedir } from "node:os"

import { plain } from "./text.ts"

/** For everything together, because very large repositories take long. */
const PATIENCE = 5_000
const MOST_OUTPUT = 1_000_000
const MOST_REMOTES = 5
const MOST_FILTERS = 100
const MOST_COMMITS = 1_000
/** The server's limits. */
const LONGEST_ADDRESS = 500
const LONGEST_BRANCH = 200

/** Without a branch, it's the repository's usual one. */
export type Repository = { address: string; branch: string }
export type Local = {
  /** Where a sandbox can clone it, if it is public. */
  repository?: Repository
  /** Why it can't, if so. */
  problem?: string
  /** What the agent wouldn't get. */
  missing: string[]
}

const SAFELY = [
  "--no-pager",
  ...["core.fsmonitor=false", "core.hooksPath=/dev/null", "safe.bareRepository=explicit"].flatMap((one) => ["-c", one]),
]
const ENVIRONMENT = {
  GIT_OPTIONAL_LOCKS: "0",
  // Some repositories get missing parts from their host when Git needs them.
  GIT_NO_LAZY_FETCH: "1",
  GIT_ALLOW_PROTOCOL: "none",
  GIT_TERMINAL_PROMPT: "0",
  LC_ALL: "C",
}
/** Where the person's own settings are. Other variables could lead to another repository. */
const KEPT = /^GIT_(CONFIG_(GLOBAL|SYSTEM|NOSYSTEM)|EXEC_PATH)$/i

type Result = { code: number; text: string; cut: boolean }
type Git = (...args: string[]) => Promise<Result>

function gitIn(folder: string, signal: AbortSignal): Git {
  const own = Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name) || KEPT.test(name))
  const options = {
    // Not in the repository, where Windows would find a program called git.
    cwd: homedir(),
    env: { ...Object.fromEntries(own), ...ENVIRONMENT },
    signal,
    killSignal: "SIGKILL",
    maxBuffer: MOST_OUTPUT,
    windowsHide: true,
  } as const
  return (...args) =>
    new Promise((done) => {
      const child = execFile("git", [...SAFELY, "-C", folder, ...args], options, (error, text) => {
        const code = error ? (typeof error.code === "number" ? error.code : -1) : 0
        done({ code, text, cut: (error?.code as unknown) === "ERR_CHILD_PROCESS_STDIO_MAXBUFFER" })
      })
      child.stdin?.end()
    })
}

/** Reads the repository that a folder is in, if any. */
export async function localRepository(folder: string, stopped?: AbortSignal): Promise<Local | undefined> {
  const tooLong = AbortSignal.timeout(PATIENCE)
  try {
    const git = gitIn(folder, stopped ? AbortSignal.any([stopped, tooLong]) : tooLong)
    if ((await line(git, "rev-parse", "--is-inside-work-tree")) !== "true") return
    const [there, files] = await Promise.all([onRemote(git), uncommitted(git)])
    return { ...there, missing: there.repository ? [...files, ...there.missing] : [] }
  } catch {
    // Such as when Git isn't installed. An empty sandbox still works.
    return
  }
}

/** The first line that Git says, or nothing if it fails. */
async function line(git: Git, ...args: string[]) {
  const { code, text } = await git(...args)
  return code === 0 ? text.split("\n")[0]! : ""
}

/** Where the repository came from, and which commits aren't there. */
async function onRemote(git: Git): Promise<Local> {
  const [head, names] = await Promise.all([line(git, "symbolic-ref", "--quiet", "HEAD"), git("remote")])
  const branch = head.replace(/^refs\/heads\//, "")
  const format = "--format=%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)"
  const [upstream = "", from = "", merges = ""] = head ? (await line(git, "for-each-ref", format, head)).split("\0") : []

  const all = names.text.split("\n").filter(Boolean)
  if (!all.length) return { problem: "This folder's repository isn't offered, because it has no remote.", missing: [] }
  const ordered = [...new Set([from, "origin", ...all])].filter((name) => all.includes(name))
  let address = ""
  let remote = ""
  let problem: string | undefined
  for (const name of ordered.slice(0, MOST_REMOTES)) {
    // Follows the person's own short forms of addresses.
    const read = webAddress(await line(git, "remote", "get-url", "--", name))
    if ("address" in read) {
      ;[address, remote] = [read.address, name]
      break
    }
    problem ??= `This folder's repository isn't offered, because its address ${read.problem}.`
  }
  if (!address) return { problem, missing: [] }

  const follows = Boolean(upstream) && from === remote
  const there = follows ? upstream : `refs/remotes/${remote}/${branch}`
  const name = follows ? merges.replace(/^refs\/heads\//, "") : branch
  const known = branch && (await line(git, "rev-parse", "--verify", "--quiet", `${there}^{commit}`))
  if (known && canBeChosen(name)) {
    const missing = await commits(git, [there], (one) => `that ${one ? "isn't" : "aren't"} pushed to ${name}`)
    return { repository: { address, branch: name }, missing }
  }
  const missing = await commits(git, [`--remotes=${remote}`], (one) => `that ${one ? "was" : "were"} never pushed`)
  if (!branch) missing.push("The commit you have checked out, because you aren't on a branch")
  else if (known) missing.push("The branch you are on, because its name can't be used here")
  else if (follows) missing.push(`The branch ${plain(branch)}, which isn't there any more`)
  else missing.push(`The branch ${plain(branch)}, which was never pushed`)
  return { repository: { address, branch: "" }, missing }
}

/** Whether what the person sees is the name itself, and the server takes it. */
const canBeChosen = (branch: string) => plain(branch) === branch && Buffer.byteLength(branch) <= LONGEST_BRANCH

/** Says how many commits none of these have. */
async function commits(git: Git, others: string[], what: (one: boolean) => string): Promise<string[]> {
  // A repository without any commit fails here, and misses none.
  if (!(await line(git, "rev-parse", "--verify", "--quiet", "HEAD^{commit}"))) return []
  const limit = `--max-count=${MOST_COMMITS + 1}`
  const { code, text } = await git("rev-list", "--count", limit, "HEAD", "--not", ...others, "--")
  const count = Number(text)
  if (code !== 0) return ["Commits that aren't pushed, if there are any. They couldn't be counted"]
  if (!count) return []
  if (count > MOST_COMMITS) return [`More than ${MOST_COMMITS.toLocaleString("en")} commits ${what(false)}`]
  return [`${count.toLocaleString("en")} ${count === 1 ? "commit" : "commits"} ${what(count === 1)}`]
}

/** Says which changes are only in the folder. */
async function uncommitted(git: Git): Promise<string[]> {
  const unknown = ["Changes that aren't committed, if there are any. They couldn't be checked"]
  // Git may run a filter for a changed file. Each has a name, so turn off every one.
  const filters = await git("config", "--null", "--name-only", "--get-regexp", "^filter\\.")
  const names = [...new Set(filters.text.split("\0").filter(Boolean))]
  // Git would read a name with this sign as another one.
  const unsafe = names.length > MOST_FILTERS || names.some((name) => name.includes("="))
  if (![0, 1].includes(filters.code) || unsafe) return unknown
  const off = names.flatMap((name) => ["-c", `${name}=`])
  // Submodules have settings of their own, so don't look into them.
  const only = ["--porcelain=v1", "-z", "--untracked-files=normal", "--no-renames", "--ignore-submodules=dirty"]
  const { code, text, cut } = await git(...off, "status", ...only)
  if (cut) return ["Many changes and new files that aren't committed"]
  if (code !== 0) return unknown
  const files = text.split("\0").filter(Boolean)
  const changed = files.filter((file) => !file.startsWith("??")).length
  const missing = []
  if (changed) missing.push(`Changes in ${changed.toLocaleString("en")} ${changed === 1 ? "file" : "files"} that aren't committed`)
  if (changed < files.length) missing.push("New files that aren't committed")
  return missing
}

/**
 * Turns the address of a remote into one that a sandbox could clone from, without any
 * username, password or token in it. Otherwise says what is wrong with the address.
 */
export function webAddress(remote: string): { address: string } | { problem: string } {
  const local = { problem: "only works on this computer" }
  let text = remote.trim()
  // Has Git run a program of that name.
  if (/^[^/:]*::/.test(text)) return local
  let ssh = /^(ssh|git\+ssh|ssh\+git):\/\//i.test(text)
  if (ssh) {
    if (!URL.canParse(text)) return { problem: "isn't complete" }
    // Its port is only for SSH.
    const { hostname, pathname } = new URL(text)
    text = `https://${hostname}${pathname}`
  } else if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) {
    // Such as git@github.com:alex/shop.git. One letter is a drive on Windows.
    const [, host, path] = /^(?:[^/]*@)?([^/:@]{2,}):\/*(.*)$/.exec(text) ?? []
    if (!host) return local
    text = `https://${host}/${path}`
    ssh = true
  }
  if (/^file:/i.test(text)) return local
  if (!/^https:/i.test(text)) return { problem: "doesn't start with https://" }
  if (!URL.canParse(text)) return { problem: "isn't complete" }
  const url = new URL(text)
  url.username = url.password = ""
  // These hosts have another name for SSH where its usual port is blocked.
  if (ssh) url.hostname = url.hostname.replace(/^(?:alt)?ssh\.(github\.com|gitlab\.com|bitbucket\.org)$/, "$1")
  if (url.search || url.hash) return { problem: "has a ? or #" }
  // Leaves out numbers, private networks and short names from the person's SSH settings.
  const top = url.hostname.replace(/\.$/, "").match(/\.([a-z]+|xn--[a-z0-9-]+)$/)?.[1]
  if (!top || ["local", "localhost", "internal", "lan", "home"].includes(top))
    return { problem: "has no public host name" }
  if (url.pathname === "/") return { problem: "isn't complete" }
  if (url.href.length > LONGEST_ADDRESS) return { problem: "is too long" }
  return { address: url.href }
}
