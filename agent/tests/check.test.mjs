// What the built program says about itself, and whether its check notices when it doesn't work. With
// the whole daemon, because the check gets copies of what that leaves behind.

import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { DatabaseSync } from "node:sqlite"
import { fileURLToPath } from "node:url"

import { labelOf } from "../label.mjs"
import { CONNECTION, KEY, PATH, until, Whole } from "./whole.mjs"

const here = (path) => fileURLToPath(new URL(path, import.meta.url))
const PROGRAM = here("../../target/sandbox/agent-daemon.mjs")
const LOGIN = "login-of-riley-0123456789"
const PLAN = "11111111-1111-4111-8111-111111111111"

const others = mkdtempSync(join(tmpdir(), "check-"))
const riley = new Whole()
/** Both in the middle of something when the daemon was killed. The check goes on with the one used last. */
const [other, session] = [crypto.randomUUID(), crypto.randomUUID()]

/** Meanwhile, the AI service has to be able to notice who asks it. */
async function check(home, env = {}) {
  const child = spawn(process.execPath, [PROGRAM, "check", home], { env: { ...process.env, PATH, ...env }, stdio: ["ignore", "pipe", "pipe"] })
  const said = { stdout: "", stderr: "" }
  for (const name of ["stdout", "stderr"]) child[name].on("data", (text) => (said[name] += text))
  const [status] = await once(child, "close")
  return { status, ...said }
}

function copy(name) {
  const home = join(others, name)
  cpSync(riley.home, home, { recursive: true })
  return home
}

before(async () => {
  await riley.open()
  await riley.start(PROGRAM)
  for (const one of [other, session]) await riley.turn(one, "Remember the blue door.")
  riley.answer = () => ({ hangs: true })
  for (const one of [other, session]) {
    const count = riley.asked.length
    await riley.send(one, "Go through it.")
    await until(() => riley.asked.length > count, () => riley.log)
  }
  await riley.end(true)
  // From now on the sandbox is gone. The AI service stays, to notice who asks it.
  riley.worker.close()
})

after(async () => {
  await riley.close()
  rmSync(others, { recursive: true, force: true })
})

test("a program says what it is", () => {
  const { goesBackTo, ...label } = labelOf(PROGRAM)
  const worker = readFileSync(here("../../crates/worker/src/claude.rs"), "utf8")
  assert.equal(label.openCode, JSON.parse(readFileSync(here("../package.json"), "utf8")).dependencies["@opencode/core"])
  assert.match(readFileSync(here("../../crates/protocol/src/lib.rs"), "utf8"), new RegExp(`PROTOCOL_VERSION: u32 = ${label.protocol};`))
  assert.equal(label.oldestWorker, label.protocol)
  assert.match(label.source, /^[0-9a-f]{64}$/)
  // `older/back.test.mjs` goes back to these.
  assert.equal(goesBackTo.length, 1)
  const { claude, claudePackage } = label
  for (const one of [claude.version, claude.sums["linux-x64-musl"], claude.sums["linux-arm64-musl"], claudePackage.sum])
    assert.ok(one && worker.includes(`"${one}"`), one)
  assert.ok(worker.includes(`claude-agent-sdk-${claudePackage.version}.tgz`))
})

test("the check passes in an empty folder", async () => {
  const { status, stdout, stderr } = await check(join(others, "empty"))
  assert.deepEqual({ status, stdout }, { status: 0, stdout: "works\n" }, stderr)
})

test("the check goes on with a copied session, and uses no key or login in it", async () => {
  const home = copy("with-logins")
  const data = join(home, ".swarm-daemon")
  // OpenCode goes on with the other session by itself. It would use this key for that, and the AI
  // service would hear of it.
  const settings = { baseURL: riley.address, apiKey: KEY }
  const provider = { name: "Riley's", package: "@opencode/ai/providers/openai-compatible", settings, models: { small: {} } }
  mkdirSync(join(data, "config"), { recursive: true })
  writeFileSync(join(data, "config", "opencode.json"), JSON.stringify({ providers: { [`ai-${CONNECTION}`]: provider } }))
  mkdirSync(join(data, "chatgpt"), { recursive: true })
  const login = JSON.stringify({ access: LOGIN, refresh: LOGIN })
  writeFileSync(join(data, "chatgpt", `${PLAN}.json`), login)
  const count = riley.asked.length

  const proxies = Object.fromEntries(["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"].map((name) => [name, riley.address]))
  const { status, stdout, stderr } = await check(home, { ...proxies, OPENAI_API_KEY: KEY, OPENAI_BASE_URL: riley.address })

  assert.deepEqual({ status, stdout }, { status: 0, stdout: "works\n" }, stderr)
  assert.equal(riley.asked.length, count, "the check used the AI service of its owner")
  for (const secret of [KEY, LOGIN]) assert.ok(!stderr.includes(secret))
  assert.equal(readFileSync(join(data, "chatgpt", `${PLAN}.json`), "utf8"), login)
})

test("the check notices a database that only fails with the next prompt", async () => {
  const home = copy("renamed")
  const database = new DatabaseSync(join(home, ".swarm-daemon", "opencode.db"))
  database.exec("ALTER TABLE session_message RENAME COLUMN data TO contents")
  database.close()
  // The daemon itself doesn't notice.
  const daemon = new Whole()
  daemon.home = copy("renamed-too")
  cpSync(home, daemon.home, { recursive: true })
  await daemon.open()
  try {
    await daemon.start(PROGRAM)
    const { body } = await daemon.ask("sessions")
    assert.deepEqual(body.sessions.map(({ id }) => id).sort(), [other, session].sort())
  } finally {
    await daemon.close()
  }

  const { status, stdout, stderr } = await check(home)
  assert.deepEqual({ status, stdout }, { status: 1, stdout: "failed: go on with an older session\n" }, stderr)
  assert.match(stderr, /table session_message has no column named data/)
})

test("the check refuses the folder of the daemon itself", async () => {
  for (const home of ["", riley.home]) {
    const { status, stderr } = await check(home, { HOME: riley.home })
    assert.equal(status, 2)
    assert.match(stderr, /needs an empty folder, or a copy/)
  }
})
