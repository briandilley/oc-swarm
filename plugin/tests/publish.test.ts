// What a run of GitHub's does at npm, with a stand-in for both.

import assert from "node:assert/strict"
import { execFile, execFileSync } from "node:child_process"
import { cpSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"

import { Registry } from "./registry.ts"

const folder = mkdtempSync(join(tmpdir(), "oc-swarm-publish-"))
const source = new URL("../..", import.meta.url).pathname
let registry: Registry

const git = (...args: string[]) => {
  const env = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_SYSTEM: "/dev/null" }
  return execFileSync("git", ["-C", folder, "-c", "user.name=Alex", "-c", "user.email=alex@example.test", ...args], { env, encoding: "utf8" }).trim()
}
/** Makes a version from a new commit, or from another version, with its tag and its file. */
function release(version: string, from?: string) {
  if (!from) git("commit", "-q", "--allow-empty", "-m", version)
  git("tag", "-a", `v${version}`, "-m", version, ...(from ? [`v${from}^{commit}`] : []))
  const commit = git("rev-parse", `v${version}^{commit}`)
  execFileSync(process.execPath, [join(folder, "plugin/npm/pack.mjs"), version, commit, join(folder, "packed")])
  return commit
}
/** Doesn't hold up the stand-in, which runs here too. */
const publish = (version: string, environment = version.includes("-") ? "beta" : "stable", patience = "20") =>
  new Promise<{ code: number; text: string }>((done) => {
    registry.claims = { ...registry.claims, environment }
    const env = {
      PATH: process.env.PATH,
      HOME: folder,
      GITHUB_ACTIONS: "true",
      ACTIONS_ID_TOKEN_REQUEST_URL: `${registry.url}/github-token`,
      ACTIONS_ID_TOKEN_REQUEST_TOKEN: "run",
      SWARM_NPM_AT: registry.url,
      SWARM_NPM_PATIENCE: patience,
    }
    const args = [join(folder, "plugin/npm/publish.mjs"), version, join(folder, "packed")]
    execFile(process.execPath, args, { env }, (error, out, err) => done({ code: Number(error?.code ?? 0), text: out + err }))
  })
const tags = () => registry.packages.get("oc-swarm")!.tags
const puts = () => registry.requests.filter((one) => one === "PUT /oc-swarm").length
const trust = (environment: string, ...permissions: string[]) =>
  registry.trusted.push({
    id: environment,
    type: "github",
    permissions,
    claims: { repository: "briandilley/oc-swarm", workflow_ref: { file: "publish.yml" }, environment },
  })

before(async () => {
  registry = await Registry.start()
  for (const part of ["LICENSE", "plugin/package.json", "plugin/README.md", "plugin/src", "plugin/npm"])
    cpSync(join(source, part), join(folder, part), { recursive: true })
  writeFileSync(join(folder, ".gitignore"), "packed\n.npm\n")
  git("init", "-q")
  git("add", "-A")
  git("commit", "-qm", "first")
})
after(() => {
  registry?.stop()
  rmSync(folder, { recursive: true, force: true })
})

test("without the package or npm's trust, it says so and publishes nothing", async () => {
  release("0.1.0-beta.1")
  const missing = await publish("0.1.0-beta.1")
  assert.equal(missing.code, 0, missing.text)
  assert.match(missing.text, /::warning::npm has no package oc-swarm/)

  // Published by hand, as the first one has to be.
  execFileSync(process.execPath, [join(folder, "plugin/npm/pack.mjs"), "0.1.0-beta.0", "0".repeat(40), join(folder, "packed")])
  registry.add(join(folder, "packed/oc-swarm-0.1.0-beta.0.tgz"), "beta")
  const refused = await publish("0.1.0-beta.1")
  assert.equal(refused.code, 1)
  assert.match(refused.text, /ENEEDAUTH[^]*::error::npm didn't let this workflow publish betas now.* Everything else of 0\.1\.0-beta\.1 is out/)
  assert.equal(puts(), 0)
  // Only from the branch that GitHub lets into this environment.
  trust("beta", "createPackage")
  assert.equal((await publish("0.1.0-beta.1", "stable")).code, 1)
  assert.equal(puts(), 0)
})

test("betas are the latest until there is a stable version, and nothing goes back or is published twice", async () => {
  const first = await publish("0.1.0-beta.1")
  assert.equal(first.code, 0, first.text)
  assert.deepEqual(tags(), { latest: "0.1.0-beta.1", beta: "0.1.0-beta.0" })
  const again = await publish("0.1.0-beta.1")
  assert.match(again.text, /npm has oc-swarm 0\.1\.0-beta\.1 already/)
  assert.deepEqual([again.code, puts()], [0, 1])

  // npm took it and works on it for longer than the run waits. Another run doesn't publish it again.
  registry.takes = 8_000
  release("0.1.0-beta.2")
  const slow = await publish("0.1.0-beta.2", "beta", "1")
  assert.equal(slow.code, 0, slow.text)
  assert.match(slow.text, /::warning::npm took oc-swarm 0\.1\.0-beta\.2, but doesn't show it yet/)
  const waits = await publish("0.1.0-beta.2")
  assert.equal(waits.code, 0, waits.text)
  assert.match(waits.text, /npm has oc-swarm 0\.1\.0-beta\.2 now/)
  registry.takes = 0
  assert.equal(tags().latest, "0.1.0-beta.2")

  // The stable version is the commit of a beta, and older than the newest one.
  release("0.1.0-beta.3")
  release("0.1.0-beta.4")
  assert.equal((await publish("0.1.0-beta.4")).code, 0)
  const late = await publish("0.1.0-beta.3")
  assert.equal(late.code, 0, late.text)
  assert.match(late.text, /0\.1\.0-beta\.4 is out, which has everything of 0\.1\.0-beta\.3/)
  release("0.1.0", "0.1.0-beta.3")
  // Nobody has set that up yet, and the version is out all the same.
  const early = await publish("0.1.0")
  assert.equal(early.code, 0, early.text)
  assert.match(early.text, /::warning::npm doesn't let this workflow publish stable versions yet/)
  assert.equal(tags().latest, "0.1.0-beta.4")
  // As long as npm has no stable version, nobody stays on that beta.
  release("0.1.1-beta.1")
  assert.equal((await publish("0.1.1-beta.1")).code, 0)
  assert.equal(tags().latest, "0.1.1-beta.1")
  trust("stable", "createPackage")
  const stable = await publish("0.1.0")
  assert.equal(stable.code, 0, stable.text)
  assert.equal(tags().latest, "0.1.0")
  release("0.1.1-beta.2")
  assert.equal((await publish("0.1.1-beta.2")).code, 0)
  assert.deepEqual(tags(), { latest: "0.1.0", beta: "0.1.1-beta.2" })
  // From then on, someone has to look at it.
  registry.trusted.pop()
  release("0.1.1")
  const lost = await publish("0.1.1")
  assert.equal(lost.code, 1)
  assert.match(lost.text, /::error::npm didn't let this workflow publish stable versions now/)
})

test("a version that someone else published stops it", async () => {
  release("0.1.2-beta.1")
  execFileSync(process.execPath, [join(folder, "plugin/npm/pack.mjs"), "0.1.2-beta.1", "f".repeat(40), join(folder, "other")])
  registry.add(join(folder, "other/oc-swarm-0.1.2-beta.1.tgz"), "beta")
  const { code, text } = await publish("0.1.2-beta.1")
  assert.equal(code, 1)
  assert.match(text, /npm has another oc-swarm 0\.1\.2-beta\.1, from commit f{40}/)
})
