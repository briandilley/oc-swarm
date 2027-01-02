import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"
import { fileURLToPath } from "node:url"

import { NO_CODE, versionsWith } from "../src/about.ts"

const folder = mkdtempSync(join(tmpdir(), "riley's copy "))
after(() => rmSync(folder, { recursive: true, force: true }))
let dates = {}
const git = (...args: string[]) => {
  const env = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_SYSTEM: "/dev/null", ...dates }
  const as = ["-c", "user.name=Alex", "-c", "user.email=alex@example.test"]
  return execFileSync("git", ["-C", folder, ...as, ...args], { env, encoding: "utf8" }).trim()
}
const commit = (text: string, file = "file") => {
  mkdirSync(join(folder, file, ".."), { recursive: true })
  writeFileSync(join(folder, file), text)
  git("add", "-A")
  git("commit", "-qm", text)
}
const script = fileURLToPath(new URL("../../version", import.meta.url))
cpSync(script, join(folder, "version"))

test("the plugin and the script agree on what comes out without a version", () => {
  const [, list] = /^NO_CODE='([^']+)'/m.exec(readFileSync(script, "utf8")) ?? []
  assert.deepEqual(NO_CODE, list?.split("\n"))
})

test("the plugin knows its version, and how to get the server's", async () => {
  assert.deepEqual(await versionsWith("0.1.0", { folder }), { server: "0.1.0", here: undefined })
  git("init", "-q")
  commit("first")
  git("tag", "-a", "v0.1.0-beta.1", "-m", "beta")
  assert.deepEqual(await versionsWith(undefined, { folder }), { server: undefined, here: "0.1.0-beta.1" })
  assert.deepEqual(await versionsWith("0.1.0-beta.1", { folder }), { server: "0.1.0-beta.1", here: "0.1.0-beta.1" })
  const update = (version: string) => `'${folder.replace("'", `'\\''`)}/update' ${version} && opencode service restart`
  assert.equal((await versionsWith("0.1.0", { folder })).update, update("0.1.0"))
  // The same commit with another name.
  git("tag", "-a", "v0.1.0", "-m", "stable")
  assert.deepEqual(await versionsWith("0.1.0-beta.1", { folder }), { server: "0.1.0-beta.1", here: "0.1.0" })

  commit("second")
  const here = `0.1.0+1.${git("rev-parse", "--short=8", "HEAD")}`
  assert.deepEqual(await versionsWith(here, { folder }), { server: here, here })
  // Nobody can fetch what someone changed, and a server doesn't get to choose what people run.
  for (const server of ["0.1.0+changed", "0.1.0; rm -rf ~", "$(id)", "--older", "development"])
    assert.deepEqual(await versionsWith(server, { folder }), { server, here })
})

test("a plugin that OpenCode installed knows its version too, and how to get the server's", async () => {
  const [one, two] = ["v0.1.0-beta.1", "HEAD"].map((name) => git("rev-parse", `${name}^{commit}`))
  git("branch", "-M", "main")
  git("tag", "-a", "v0.2.0-beta.1", "-m", "beta")
  // Anyone can bring their own commit to the same address with a pull request.
  git("switch", "-qc", "theirs")
  commit("theirs")
  const theirs = git("rev-parse", "HEAD")
  git("switch", "-q", "main")
  git("branch", "develop")
  git("switch", "-q", "develop")
  commit("third")
  const three = git("rev-parse", "HEAD")
  git("switch", "-q", "main")

  const cache = join(folder, "cache")
  writeFileSync(join(folder, ".git/info/exclude"), "/cache/")
  const address = `git+file://${folder.replaceAll(" ", "%20")}`
  const install = (commit: string, more: string) => {
    const from = `${address}#${more}`
    mkdirSync(join(cache, "node_modules/swarm-plugin"), { recursive: true })
    writeFileSync(join(cache, "package.json"), JSON.stringify({ dependencies: { "swarm-plugin": from } }))
    const packages = { "node_modules/swarm-plugin": { resolved: `${address}#${commit}::path:plugin` } }
    writeFileSync(join(cache, "package-lock.json"), JSON.stringify({ packages }))
    return (server?: string) => versionsWith(server, { folder: join(cache, "node_modules"), open: "/home/riley/shop" })
  }
  const sh = (text: string) => `'${text.replaceAll("'", `'\\''`)}'`
  const to = (wanted: string, from: string) =>
    `opencode plugin add ${sh(`${address}#${wanted}::path:plugin`)} && opencode plugin remove ${sh(`${address}#${from}`)}`

  const stable = install(two!, "path:plugin")
  assert.deepEqual(await stable(), { server: undefined, here: "0.2.0-beta.1" })
  assert.deepEqual(await stable("0.2.0-beta.1"), { server: "0.2.0-beta.1", here: "0.2.0-beta.1" })
  // The same as the script says in a copy.
  git("tag", "-a", "v0.2.0", "-m", "stable")
  assert.deepEqual(await stable("0.2.0-beta.1"), { server: "0.2.0-beta.1", here: "0.2.0" })
  assert.equal((await versionsWith(undefined, { folder })).here, "0.2.0")
  assert.equal((await stable("0.1.0")).update, to("v0.1.0", "path:plugin"))
  const later = `0.2.0+1.${three.slice(0, 8)}`
  assert.deepEqual(await stable(later), { server: later, here: "0.2.0", update: to(three, "path:plugin") })

  // Whoever follows a branch goes on doing so if that is enough.
  const updates = (more: string) => `cd /home/riley/shop && opencode plugin update ${sh(`${address}#${more}`)}`
  assert.equal((await install(one!, "path:plugin")("0.2.0")).update, updates("path:plugin"))
  const beta = install(two!, "develop::path:plugin")
  assert.equal((await beta(later)).update, updates("develop::path:plugin"))
  assert.deepEqual(await install(three, "develop::path:plugin")(later), { server: later, here: later })

  // Nobody checked these, or nobody can get them.
  install(two!, "path:plugin")
  for (const server of [`0.2.0+1.${theirs.slice(0, 8)}`, "0.9.0", "0.1.0+changed", "0.1.0; rm -rf ~", "development"])
    assert.deepEqual(await stable(server), { server, here: "0.2.0" })

  // Newer guides are still the same version. Like GitHub, this one leaves out the files, and gives them if someone asks.
  git("config", "uploadpack.allowFilter", "true")
  git("config", "uploadpack.allowAnySHA1InWant", "true")
  commit("better", "docs/guide/new.md")
  commit("better", "README.md")
  const guides = install(git("rev-parse", "HEAD"), "path:plugin")
  assert.deepEqual(await guides("0.2.0"), { server: "0.2.0", here: "0.2.0" })
  assert.deepEqual(await versionsWith("0.2.0", { folder }), { server: "0.2.0", here: "0.2.0" })
  assert.equal((await guides("0.1.0")).update, to("v0.1.0", "path:plugin"))
  commit("fourth")
  const four = git("rev-parse", "HEAD")
  assert.equal((await install(four, "path:plugin")()).here, `0.2.0+3.${four.slice(0, 8)}`)

  // A fix goes to one branch and comes back to the other, and all of it has the same date. A clock can be wrong.
  dates = { GIT_AUTHOR_DATE: "1700000000 +0000", GIT_COMMITTER_DATE: "1700000000 +0000" }
  const tag = (version: string) => git("tag", "-a", `v${version}`, "-m", version)
  commit("fifth")
  tag("0.3.0")
  git("branch", "fixes")
  commit("sixth")
  tag("0.3.1-beta.1")
  git("switch", "-q", "fixes")
  commit("fix", "fix")
  tag("0.3.1")
  git("switch", "-q", "main")
  commit("seventh")
  tag("0.3.2-beta.1")
  git("merge", "-q", "--no-ff", "-m", "back", "fixes")
  tag("0.3.2-beta.2")
  git("switch", "-q", "fixes")
  git("merge", "-q", "--no-ff", "-m", "both", "main")
  commit("better", "fix")
  const five = git("rev-parse", "HEAD")
  const both = `0.3.2-beta.2+2.${five.slice(0, 8)}`
  assert.equal((await install(five, "path:plugin")()).here, both)
  assert.equal((await versionsWith(undefined, { folder })).here, both)

  // Without the repository, it only says what it knows.
  const alone = async (server: string) => {
    writeFileSync(join(cache, "package.json"), JSON.stringify({ dependencies: { "swarm-plugin": "git+file:///nowhere#path:plugin" } }))
    return versionsWith(server, { folder: join(cache, "node_modules") })
  }
  install(three, "path:plugin")
  assert.deepEqual(await alone("0.2.0"), { server: "0.2.0", here: `commit ${three.slice(0, 8)}` })
  assert.deepEqual(await alone(later), { server: later, here: later })
})

test("a plugin from npm knows its version too, and how to get the server's", async () => {
  const versions = { "0.1.0-beta.1": { gitHead: "a" }, "0.1.0-beta.2": { gitHead: "b" }, "0.1.0": { gitHead: "b" }, "0.1.1-beta.1": {} }
  const about = { "dist-tags": { latest: "0.1.0", beta: "0.1.1-beta.1" }, versions }
  let asked = 0
  const npm = createServer((_request, response) => (asked++, response.end(JSON.stringify(about))))
  await new Promise<void>((ready) => npm.listen(0, "127.0.0.1", ready))
  const registry = `http://127.0.0.1:${(npm.address() as AddressInfo).port}`
  const cache = join(folder, "from-npm")
  const install = (version: string, target?: string) => {
    mkdirSync(join(cache, "node_modules/oc-swarm"), { recursive: true })
    writeFileSync(join(cache, "package.json"), JSON.stringify({ dependencies: { "oc-swarm": version } }))
    const packages = { "": { dependencies: { "oc-swarm": version } }, "node_modules/oc-swarm": { version, resolved: `${registry}/oc-swarm/-/oc-swarm-${version}.tgz` } }
    writeFileSync(join(cache, "package-lock.json"), JSON.stringify({ packages }))
    const around = { folder: join(cache, "node_modules"), open: "/home/riley/shop", target: async () => target }
    return (server?: string, misses?: (plugin: string) => Promise<boolean>) => versionsWith(server, { ...around, misses })
  }
  try {
    const first = install("0.1.0-beta.1", "oc-swarm@latest")
    assert.deepEqual(await first(), { server: undefined, here: "0.1.0-beta.1" })
    assert.deepEqual(await first("0.1.0-beta.1"), { server: "0.1.0-beta.1", here: "0.1.0-beta.1" })
    // As after an update that OpenCode made by itself.
    rmSync(join(cache, "package.json"))
    assert.deepEqual(await first(), { server: undefined, here: "0.1.0-beta.1" })
    // What is no version can't be at npm.
    assert.deepEqual(await first("0.1.0; rm -rf ~"), { server: "0.1.0; rm -rf ~", here: "0.1.0-beta.1" })
    assert.equal(asked, 0)
    // Whoever follows a tag goes on doing so if that is enough.
    const updates = (target: string) => `cd /home/riley/shop && opencode plugin update ${target}`
    assert.equal((await first("0.1.0")).update, updates("'oc-swarm@latest'"))
    assert.equal((await install("0.1.0-beta.1", "oc-swarm")("0.1.0")).update, updates("oc-swarm"))
    assert.equal((await install("0.1.0", "oc-swarm@beta")("0.1.1-beta.1")).update, updates("'oc-swarm@beta'"))
    const add = (version: string) => `opencode plugin add oc-swarm@${version}`
    assert.equal((await install("0.1.0", "oc-swarm@latest")("0.1.0-beta.1")).update, add("0.1.0-beta.1"))
    assert.equal((await install("0.1.0-beta.1", "oc-swarm@0.1.0-beta.1")("0.1.0")).update, add("0.1.0"))
    assert.equal((await install("0.1.0-beta.1")("0.1.0")).update, add("0.1.0"))
    // The same command again wouldn't change the settings, so OpenCode wouldn't notice anything.
    const names: string[] = []
    const missed = (is: boolean) => async (plugin: string) => (names.push(plugin), is)
    const beta = install("0.1.0", "oc-swarm@latest")
    assert.deepEqual(await beta("0.1.0-beta.1", missed(true)), { server: "0.1.0-beta.1", here: "0.1.0", isMissed: true })
    assert.equal((await beta("0.1.0-beta.1", missed(false))).update, add("0.1.0-beta.1"))
    assert.deepEqual(names, ["oc-swarm@0.1.0-beta.1", "oc-swarm@0.1.0-beta.1"])
    // A stable version and the beta that it was, and servers with something that npm never got.
    const second = install("0.1.0-beta.2", "oc-swarm@latest")
    assert.deepEqual(await second("0.1.0"), { server: "0.1.0", here: "0.1.0-beta.2" })
    for (const server of ["0.9.0", "0.1.0+3.af79cc89"])
      assert.deepEqual(await second(server), { server, here: "0.1.0-beta.2", isMissing: true })
  } finally {
    npm.close()
  }
  assert.deepEqual(await install("0.1.0", "oc-swarm@latest")("0.1.0-beta.1"), { server: "0.1.0-beta.1", here: "0.1.0" })
})
