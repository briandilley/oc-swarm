// Builds the agent daemon with another version of OpenCode, and tries whether the swarm works with it:
//
//   npm run try -- 2.7.0
//
// Also takes `latest` and `dev`, OpenCode's names for its newest release and development version.
// `--all` goes on after a part that failed, and `--keep` keeps the packages, to look for the cause.
// It always goes on after plans, because people may use a version that only doesn't work with those.
// Nothing here changes. What was built is in `target/try/<version>`, with the lock file for it.
//
// It says each part as it begins, and in the end `works`, or `failed: ` with the parts that did. It
// needs the internet for the packages. After that, OpenCode runs with your rights, as in our tests.
// `builder.mjs` does the same in a container beside the server, where it has none.

import { spawn, spawnSync } from "node:child_process"
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync } from "node:fs"
import { rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"

import { labelOf } from "./label.mjs"

const repository = fileURLToPath(new URL("../", import.meta.url))
const OPENCODE = ["core", "plugin", "sdk"].map((name) => `@opencode/${name}`)
/** All that the daemon and its tests are made of. */
const SOURCE = ["agent", "plugin/src", "plugin/tests/model-server.ts", "crates/protocol", "crates/worker/src"]
const CLAUDE = "@anthropic-ai/claude-agent-sdk"
/** For one step, in milliseconds. The longest one takes about two minutes. */
const LONGEST = 15 * 60_000
/** More of them slow each other down until some fail. */
const AT_ONCE = 2

/** Tests of what people could be without. All others belong to `sandbox`. */
const PLANS = { claude: ["claude-plans.test.mjs"], chatgpt: ["chatgpt.test.mjs", "requests.test.mjs"] }
/** These are about how we build and test, about this script, and about a Mac. The builder runs in Alpine, which can't say anything about that. */
const NOT_ABOUT_OPENCODE = ["origin.test.mjs", "running.test.mjs", "source.test.mjs", "try.test.mjs", "mac.test.ts"]

/** Which tests each part runs. If one of `sandbox` fails, nobody can use that version. */
export function testsOf(agent) {
  const others = readdirSync(join(agent, "tests")).filter((file) => /\.test\.(mjs|ts)$/.test(file))
  return { sandbox: others.filter((file) => ![...NOT_ABOUT_OPENCODE, ...Object.values(PLANS).flat()].includes(file)), ...PLANS }
}

/** The parts in their order, in words that a page can show. */
export const PARTS = {
  packages: "get its packages",
  fits: "fit our agent daemon",
  basics: "work on its own",
  sandbox: "work with sandboxes, keys and subagents",
  claude: "work with Claude plans",
  chatgpt: "work with ChatGPT plans",
  back: "go back to the version from before",
}

/** How many steps failed because Node gave up. It sizes its memory by what the container may use. */
export let fullHeaps = 0

/** Ends everything that a step started, also if it takes too long. */
function run(program, words, { cwd, env }) {
  return new Promise((resolve) => {
    const child = spawn(program, words, { cwd, env, stdio: ["ignore", "pipe", "pipe"], detached: true })
    const end = () => {
      try {
        process.kill(-child.pid, "SIGKILL")
      } catch {
        // It has ended.
      }
    }
    let said = ""
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (text) => (said += text))
    const late = setTimeout(() => ((said += "\nIt took too long.\n"), end()), LONGEST)
    process.once("exit", end)
    child.on("error", (error) => (said += error))
    child.on("exit", end)
    child.on("close", (code) => {
      clearTimeout(late)
      process.off("exit", end)
      if (code !== 0 && said.includes("heap out of memory")) fullHeaps++
      if (code !== 0) console.error(`${[program, ...words].join(" ")}\n${said.trimEnd()}\n`)
      resolve({ works: code === 0, said })
    })
  })
}

/** Without what `npm run` adds, which can be about another folder, and without any script of a package. */
export function npm(words, cwd) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^npm_(package|lifecycle|config_(local_)?prefix$)/i.test(name)))
  return run("npm", [...words, "--ignore-scripts", "--no-audit", "--no-fund", "--loglevel=error"], { cwd, env })
}

const read = (path) => JSON.parse(readFileSync(path, "utf8"))

/**
 * Runs parts with a folder that has our source, its packages, and the version from before in `older`.
 * `tells` hears of each part as it begins and ends, and is waited for. After `fits`, the program is
 * there, and nothing of the new version has run yet.
 */
export async function tryParts(folder, tested, parts, { goesOn = false, packages = getPackages, tells = async () => {} } = {}) {
  const agent = join(folder, "agent")
  const program = join(folder, "target/sandbox/agent-daemon.mjs")
  const own = realpathSync(mkdtempSync(join(tmpdir(), "try-")))
  // No key, setting or login of whoever runs this.
  const env = { PATH: process.env.PATH, HOME: own, TMPDIR: own }
  const node = (words, more) => run(process.execPath, words, { cwd: agent, env: { ...env, ...more } })
  /** Some fail by chance on a computer that is busy. So only what fails twice counts. */
  const tests = async (files, more) => {
    const [waiting, again] = [[...files], []]
    const one = (file) => node(["--test", file], more)
    await Promise.all(
      Array.from({ length: AT_ONCE }, async () => {
        for (let file; (file = waiting.shift()); ) if (!(await one(file)).works) again.push(file)
      }),
    )
    for (const file of again) {
      console.error(`Once more: ${file}`)
      if (!(await one(file)).works) return false
    }
    return true
  }
  const inTests = (part) => testsOf(agent)[part].map((file) => join("tests", file))
  const doing = {
    packages: () => packages(agent),
    fits: async () => {
      // By its own path. What npm links in `.bin` can come from any package.
      const types = await node(["node_modules/typescript/bin/tsc"])
      return takesOurClaude(agent) && types.works
    },
    basics: async () => (await node([program, "check", join(own, "check")])).works,
    sandbox: () => tests(inTests("sandbox")),
    claude: () => tests(inTests("claude")),
    chatgpt: () => tests(inTests("chatgpt")),
    back: () => tests(["older/back.test.mjs"], { SWARM_OLDER_PROGRAM: tested }),
  }

  const failed = []
  try {
    for (const part of parts) {
      console.log(PARTS[part])
      await tells(part, "running")
      let works = await doing[part]()
      // Only after its packages were checked, and before anything of them runs.
      if (part === "fits" && (works || goesOn)) works = (await node(["build.mjs"])).works && works
      await tells(part, works ? "passed" : "failed")
      if (works) continue
      failed.push(part)
      // Without these, nothing else can run.
      if (!(goesOn || part in PLANS) || part === "packages" || !existsSync(program)) break
    }
  } finally {
    // Not in one go: a bad version could leave so much there that this process hears nothing meanwhile.
    await rm(own, { recursive: true, force: true })
  }
  return failed
}

/** From OpenCode's place at npm. Nothing of them runs here. */
async function getPackages(agent) {
  // npm compares each package with its checksum in the lock file, and then npm's signatures, and
  // where a package was built if it says so.
  if (!(await npm(["ci"], agent)).works || !(await npm(["audit", "signatures"], agent)).works) return false
  // The tests need Anthropic's package too, and can't connect to anything later.
  const get = 'import("./tests/anthropic.mjs").then((all) => all.getPackage())'
  return (await run(process.execPath, ["-e", get], { cwd: agent, env: process.env })).works
}

/** The worker has one version of Anthropic's package, and OpenCode says which one it needs. */
function takesOurClaude(agent) {
  const needs = read(join(agent, "node_modules/@opencode/core/package.json")).peerDependencies?.[CLAUDE]
  const has = labelOf(join(repository, "target/sandbox/agent-daemon.mjs")).claudePackage.version
  if (needs === has) return true
  console.error(`This OpenCode needs version ${needs} of ${CLAUDE}. crates/worker/src/claude.rs has ${has}.`)
  return false
}

export function copySource(folder) {
  const isOurs = (path) => !/\/(node_modules|\.DS_Store)$/.test(path)
  for (const part of SOURCE) cpSync(join(repository, part), join(folder, part), { recursive: true, filter: isOurs })
}

/** Our source with the lock file for this version. All that we have already stays as it is. */
export async function prepare(version, folder) {
  rmSync(folder, { recursive: true, force: true })
  copySource(folder)
  const agent = join(folder, "agent")
  // As in an update: the version that we have becomes the one to go back to.
  for (const file of ["package.json", "package-lock.json"]) copyFileSync(join(agent, file), join(agent, "older", file))
  return (await npm(["install", "--package-lock-only", "--save-exact", ...OPENCODE.map((name) => `${name}@${version}`)], agent)).works
}

function versionOf(name) {
  if (/^\d+\.\d+\.\d+(-[\w.-]+)?$/.test(name)) return name
  if (!/^[a-z]+$/.test(name)) return
  const { stdout, status } = spawnSync("npm", ["view", `@opencode/core@${name}`, "version"], { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] })
  return status === 0 && stdout.trim() ? versionOf(stdout.trim()) : undefined
}

async function main() {
  const options = process.argv.slice(2)
  const [name = "", ...more] = options.filter((one) => !["--all", "--keep"].includes(one))
  const version = more.length ? undefined : versionOf(name)
  if (!version) {
    console.error("Say which version of OpenCode to try, such as: npm run try -- 2.7.0")
    return 2
  }
  const folder = join(repository, "target/try", version)
  const tested = join(repository, "target/sandbox/agent-daemon.mjs")
  console.log(`OpenCode ${version}`)
  const isThere = await prepare(version, folder)
  const failed = isThere ? await tryParts(folder, tested, Object.keys(PARTS), { goesOn: options.includes("--all") }) : ["packages"]
  if (!options.includes("--keep")) rmSync(join(folder, "agent/node_modules"), { recursive: true, force: true })
  console.log(failed.length ? `failed: ${failed.map((part) => PARTS[part]).join(", ")}` : "works")
  return failed.length ? 1 : 0
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = await main()
