// `try.mjs` with real versions of OpenCode, from npm. Takes several minutes and about 300 MB, so it
// isn't part of `npm test`. Run it after changes there: npm run test:try

import assert from "node:assert/strict"
import { spawn, spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import http from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const agent = fileURLToPath(new URL("../../", import.meta.url))
/** The one that our own OpenCode replaced. */
const BEFORE = JSON.parse(readFileSync(join(agent, "older/package.json"), "utf8")).dependencies["@opencode/core"]
const REGISTRY = "https://registry.npmjs.org"

/** Its last line, and everything that it said about failures. */
const tryVersion = (version, more = {}) =>
  new Promise((resolve) => {
    // npm takes them in capitals too.
    const others = Object.entries(process.env).filter(([name]) => !(name.toLowerCase() in more))
    const env = { ...Object.fromEntries(others), ...more }
    const child = spawn(process.execPath, ["try.mjs", version], { cwd: agent, env, stdio: ["ignore", "pipe", "pipe"] })
    let [said, problems] = ["", ""]
    child.stdout.on("data", (text) => (said += text))
    child.stderr.on("data", (text) => (problems += text))
    child.on("close", (code) => resolve({ code, result: said.trim().split("\n").at(-1), problems }))
  })

test("the version before ours works", async () => {
  const { code, result, problems } = await tryVersion(BEFORE)
  assert.deepEqual({ code, result }, { code: 0, result: "works" }, problems)
})

test("a version that lacks something doesn't fit", async () => {
  const { code, result, problems } = await tryVersion("2.5.1")
  assert.deepEqual({ code, result }, { code: 1, result: "failed: fit our agent daemon" }, problems)
  assert.match(problems, /error TS\d+/)
})

test("a package that someone changed on its way is refused", async () => {
  let changed = 0
  const server = http.createServer(async (request, response) => {
    const answer = await fetch(REGISTRY + request.url, { headers: { accept: request.headers.accept ?? "*/*" } }).catch(() => undefined)
    if (!answer) return void response.destroy()
    const body = Buffer.from(await answer.arrayBuffer())
    if (request.url.endsWith(`/core-${BEFORE}.tgz`)) (body[body.length >> 1] ^= 1), (changed += 1)
    response.writeHead(answer.status, { "content-type": answer.headers.get("content-type") ?? "application/octet-stream" }).end(body)
  })
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
  // Without what npm has already, or it wouldn't ask for the package.
  const cache = mkdtempSync(join(tmpdir(), "versions-"))
  try {
    const address = `http://127.0.0.1:${server.address().port}/`
    const { code, result, problems } = await tryVersion(BEFORE, { npm_config_registry: address, npm_config_cache: cache })
    assert.deepEqual({ code, result }, { code: 1, result: "failed: get its packages" }, problems)
    assert.match(problems, /EINTEGRITY/)
    assert.ok(changed > 0)
  } finally {
    server.close()
    server.closeAllConnections()
    rmSync(cache, { recursive: true, force: true })
  }
})

test("a name that is no version is refused", () => {
  const { status, stderr } = spawnSync(process.execPath, ["try.mjs", "--registry=x"], { cwd: agent, encoding: "utf8" })
  assert.equal(status, 2)
  assert.match(stderr, /Say which version/)
})
