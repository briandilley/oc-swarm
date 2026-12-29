// The plugin from npm, with a stand-in for its registry and the real OpenCode. Nothing here needs a swarm.

import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs"
import { readFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, afterEach, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { versionsWith } from "../src/about.ts"
import { Registry } from "./registry.ts"
import { Computer } from "./terminal.ts"

const COMMIT = "a".repeat(40)
const packed = mkdtempSync(join(tmpdir(), "oc-swarm-packed-"))
let registry: Registry
let laptop: Computer

/** What a run of GitHub's would publish. */
function pack(version: string, commit = COMMIT) {
  execFileSync(process.execPath, [new URL("../npm/pack.mjs", import.meta.url).pathname, version, commit, packed])
  return join(packed, `oc-swarm-${version}.tgz`)
}
const plugins = async () => JSON.parse(await readFile(laptop.settings, "utf8")).plugins as string[]
const listed = () => laptop.shellIn("project", "opencode plugin list")
async function lists(version: string) {
  for (const deadline = Date.now() + 60_000; ; await sleep(200)) {
    const all = await listed()
    if (all.split(/\s+/).includes(version)) return
    if (Date.now() > deadline) throw new Error(`OpenCode never listed ${version}:\n${all}`)
  }
}
/** What `/swarm-details` says about the plugin that OpenCode installed last. */
async function knows(version: string) {
  const all = join(laptop.home, ".cache/opencode/npm/oc-swarm@latest")
  const last = readdirSync(all).filter((time) => /^\d+$/.test(time)).sort().at(-1)!
  assert.equal((await versionsWith(undefined, { folder: join(all, last, "node_modules") })).here, version)
}
/** Starts OpenCode's service again, as after someone turned on the computer. */
const restarts = () => laptop.shellIn("project", "opencode service restart")

before(async () => {
  registry = await Registry.start()
  laptop = await Computer.start({ npm_config_registry: `${registry.url}/` })
})
after(async () => {
  await laptop?.stop()
  registry?.stop()
  rmSync(packed, { recursive: true, force: true })
})
afterEach(() => laptop.reset())

test("the package has only what the plugin needs, and nothing in it runs by itself", () => {
  const file = pack("0.0.1")
  const names = execFileSync("tar", ["-tzf", file], { encoding: "utf8" }).trim().split("\n")
  const others = names.filter((name) => !/^package\/src\/[\w-]+\.tsx?$/.test(name))
  assert.deepEqual(others.sort(), ["package/LICENSE", "package/README.md", "package/package.json"])
  const about = JSON.parse(execFileSync("tar", ["-xzOf", file, "package/package.json"], { encoding: "utf8" }))
  assert.deepEqual([about.name, about.version, about.gitHead], ["oc-swarm", "0.0.1", COMMIT])
  for (const without of ["private", "scripts", "dependencies", "devDependencies"]) assert.ok(!(without in about), without)
  assert.throws(() => pack("0.0.1+changed"))
  // Another one would change what OpenCode has installed for everybody who follows a branch of the repository.
  assert.equal(JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")).name, "swarm-plugin")
})

test("one short command installs the plugin from npm, and it goes from betas to stable versions by itself", async () => {
  await laptop.configure({ plugins: [] })
  registry.add(pack("0.1.0-beta.1"), "latest")
  assert.match(await laptop.shellIn("project", "opencode plugin add oc-swarm@latest"), /installed and added to/)
  assert.deepEqual(await plugins(), ["oc-swarm@latest"])
  let terminal = await laptop.opencode()
  await terminal.type("/swarm-sign")
  await terminal.shows("End this device's access to the swarm")
  await terminal.type("\x15")
  await lists("0.1.0-beta.1")
  await knows("0.1.0-beta.1")
  await terminal.close()

  for (const next of ["0.1.0-beta.2", "0.1.0"]) {
    registry.add(pack(next), "latest")
    await restarts()
    terminal = await laptop.opencode()
    await lists(next)
    // OpenCode leaves fewer files there than after the command.
    await knows(next)
    await terminal.close()
  }
  assert.deepEqual(await plugins(), ["oc-swarm@latest"])
})

test("without a tag, or with the one for betas, OpenCode asks first, and each command takes the place of the last one", async () => {
  await laptop.configure({ plugins: [] })
  registry.add(pack("0.2.0"), "latest")
  registry.add(pack("0.3.0-beta.1"), "beta")
  await laptop.shellIn("project", "opencode plugin add oc-swarm")
  await laptop.shellIn("project", "opencode plugin add oc-swarm@beta")
  assert.deepEqual(await plugins(), ["oc-swarm@beta"])
  let terminal = await laptop.opencode()
  await lists("0.3.0-beta.1")
  await terminal.close()

  registry.add(pack("0.3.0-beta.2"), "beta")
  await restarts()
  terminal = await laptop.opencode()
  await terminal.command("/plugins")
  await terminal.shows(/TUI oc-swarm Server oc-swarm/)
  await terminal.type("\x1b[B")
  await terminal.shows(/update available.* update ctrl\+u/)
  await lists("0.3.0-beta.1")
  await terminal.control("u")
  await terminal.hides("update available")
  await lists("0.3.0-beta.2")
  await terminal.close()

  // What /swarm-details says for a server with that version.
  await laptop.shellIn("project", "opencode plugin add oc-swarm@0.2.0")
  assert.deepEqual(await plugins(), ["oc-swarm@0.2.0"])
  terminal = await laptop.opencode()
  await lists("0.2.0")
  await terminal.close()
})

test("with the plugin from npm and from somewhere else too, only the first one runs, and OpenCode says so", async () => {
  registry.add(pack("0.4.0"), "latest")
  await laptop.configure()
  await laptop.shellIn("project", "opencode plugin add oc-swarm@latest")
  assert.deepEqual(await plugins(), [join(laptop.home, "plugin"), "oc-swarm@latest"])
  const terminal = await laptop.opencode()
  await terminal.shows("1 plugin failed")
  await terminal.type("/swarm-sign")
  await terminal.shows("End this device's access to the swarm")
  assert.equal(terminal.count("End this device's access to the swarm"), 1)
  await terminal.close()
})
