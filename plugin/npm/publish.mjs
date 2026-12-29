// Publishes the plugin at npm, once the version is out at GitHub:
//   node plugin/npm/publish.mjs 0.1.0-beta.4 <folder with the file of pack.mjs>
// .github/workflows/publish.yml runs it, and npm lets in that workflow without any password or token that we would have to
// keep. It can end anywhere, and goes on when it runs again. See docs/releasing.md.
import { execFileSync, spawnSync } from "node:child_process"
import { appendFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

const NAME = "oc-swarm"
const [version = "", folder = ""] = process.argv.slice(2)
// For tests with a stand-in.
const registry = (process.env.SWARM_NPM_AT || "https://registry.npmjs.org").replace(/\/+$/, "")
/** npm says that a new version can take some minutes. Some took much longer, and nothing here depends on it. The next
 * version of this branch waits meanwhile. */
const PATIENCE = Number(process.env.SWARM_NPM_PATIENCE || 300) * 1_000

/** For whoever looks at the run at GitHub. */
function say(text, kind = "notice") {
  console.log(process.env.GITHUB_ACTIONS ? `::${kind}::${text}` : text)
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`)
}
function fail(text) {
  say(text, "error")
  process.exit(1)
}

if (!/^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(version) || !folder) fail("See the first lines of plugin/npm/publish.mjs.")
const file = resolve(folder, `${NAME}-${version}.tgz`)
const isBeta = version.includes("-")

const git = (...args) => execFileSync("git", ["-C", join(import.meta.dirname, "../.."), ...args], { encoding: "utf8" }).trim()
const commitOf = (one) => git("rev-parse", `refs/tags/v${one}^{commit}`)
const isIn = (one, other) => spawnSync("git", ["-C", import.meta.dirname, "merge-base", "--is-ancestor", one, other]).status === 0
const versions = git("tag", "-l", "v*").split("\n").map((tag) => tag.slice(1)).filter((one) => /^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(one))
if (!versions.includes(version)) fail(`${version} has no tag yet, so its plugin isn't published at npm.`)
const commit = commitOf(version)

/** What npm knows about the package, or nothing if there is none. */
async function published() {
  for (let tries = 1; ; tries++) {
    try {
      const answer = await fetch(`${registry}/${NAME}`, { cache: "no-store", signal: AbortSignal.timeout(30_000) })
      if (answer.status === 404) return
      if (answer.ok) return await answer.json()
      if (tries === 5) fail(`npm answers with ${answer.status}. Everything else of ${version} is out. Run this job again.`)
    } catch (error) {
      if (tries === 5) fail(`npm doesn't answer (${error.message}). Everything else of ${version} is out. Run this job again.`)
    }
    await sleep(tries * 2_000)
  }
}

const before = await published()
if (!before) {
  say(`npm has no package ${NAME}, so the plugin isn't published there. Everything else of ${version} is out.`, "warning")
  process.exit()
}

/** Whether people can get it. npm never changes a version, so another one with this number is a mistake of ours, or worse. */
function isThere(about) {
  const found = about?.versions?.[version]
  if (found && found.gitHead !== commit)
    fail(`npm has another ${NAME} ${version}, from commit ${found.gitHead ?? "unknown"}. Find out who published it.`)
  return Boolean(found)
}

if (isThere(before)) {
  say(`npm has ${NAME} ${version} already.`)
  process.exit()
}
// Its tag at npm would go back to this one, and so would everybody who follows it.
const newer = versions.find((one) => one.includes("-") === isBeta && commitOf(one) !== commit && isIn(commit, commitOf(one)))
if (newer) {
  say(`${newer} is out, which has everything of ${version}. So ${version} isn't published at npm any more.`)
  process.exit()
}

// `latest` is what people get who don't ask for anything else. Until a stable version is out, that is the newest beta,
// because npm would otherwise give them the first one for ever. npm gives a version only one tag while it's published.
// This asks npm and not Git, so that a stable version that npm didn't take doesn't leave everybody on an old beta.
const hasStable = Object.keys(before.versions ?? {}).some((one) => !one.includes("-"))
const tag = isBeta && hasStable ? "beta" : "latest"
const args = ["publish", file, "--tag", tag, "--access", "public", "--ignore-scripts", "--registry", `${registry}/`]
const { status, stdout, stderr } = spawnSync("npm", args, { encoding: "utf8" })
console.log(stdout, stderr)
// An earlier run got this far, and npm wasn't done yet.
const hasIt = /cannot publish over|previously published/i.test(stderr)
const again = `Everything else of ${version} is out. See "The plugin at npm" in docs/releasing.md, and then run this one job again.`
if (status !== 0 && !hasIt) {
  if (!/ENEEDAUTH/.test(stderr)) fail(`npm didn't take ${NAME} ${version}. ${again}`)
  // npm doesn't say why, and it can also be a short problem there. Someone sets it up for stable versions right before the
  // first one, so until npm has one, it's no failure.
  const kind = isBeta ? "betas" : "stable versions"
  if (isBeta || hasStable) fail(`npm didn't let this workflow publish ${kind} now, so ${NAME} ${version} isn't there. ${again}`)
  say(`npm doesn't let this workflow publish ${kind} yet, so ${NAME} ${version} isn't there. ${again}`, "warning")
  process.exit()
}

const end = Date.now() + PATIENCE
while (!isThere(await published())) {
  if (Date.now() > end) {
    say(`npm took ${NAME} ${version}, but doesn't show it yet. That can take an hour. Nobody has to publish it again.`, "warning")
    process.exit()
  }
  await sleep(Math.min(15_000, PATIENCE / 10))
}
say(`npm has ${NAME} ${version} now, as "${tag}".`)
