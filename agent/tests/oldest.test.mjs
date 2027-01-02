// The daemon with the oldest worker that its label says it can run on. See `oldest/README.md`.

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmodSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import net from "node:net"
import { homedir } from "node:os"
import { basename, dirname, join, relative } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import protobuf from "protobufjs"

import { labelOf } from "../label.mjs"
import { PROGRAM as CLAUDE, SDK } from "../src/claude-programs.ts"
import { PICTURE, says, until, Whole, WORKER } from "./whole.mjs"

const here = (path) => fileURLToPath(new URL(path, import.meta.url))
const read = (path) => readFileSync(here(path), "utf8")
const DAEMON = here("../../target/sandbox/agent-daemon.mjs")
const { oldestWorker, protocol } = labelOf(DAEMON)
const PROTOS = ["sandbox", "terminal", "ports"]

const riley = new Whole()
before(() => riley.open())
after(() => riley.close())

test("what the oldest worker offers is saved", () => {
  assert.deepEqual(readdirSync(here("../oldest")).filter((name) => name !== "README.md"), [String(oldestWorker)])
  assert.ok(oldestWorker <= protocol)
  // Later versions may offer more, which the daemon has to do without.
  if (oldestWorker < protocol) return
  const messages = (folder) => {
    const root = new protobuf.Root()
    for (const name of PROTOS) protobuf.parse(read(`${folder}/${name}.proto`), root)
    // Comments may change.
    return JSON.parse(JSON.stringify(root))
  }
  assert.deepEqual(messages(`../oldest/${oldestWorker}/swarm/v1`), messages("../../crates/protocol/proto/swarm/v1"))
  const [agents, backend] = ["agents", "backend"].map((name) => read(`../../crates/worker/src/${name}.rs`))
  const [, own] = /let mut environment = HashMap::from\(\[(.*?)\]\);/s.exec(agents)
  const [, proxy] = /fn proxy_variables\(\).*?\n {4}\[(.*?)\n {4}\]/s.exec(backend)
  const names = [...`${own}${proxy}`.matchAll(/\("(\w+)"/g)].map(([, name]) => name)
  assert.deepEqual(["HOME", ...names].sort(), Object.keys(WORKER.environment).sort())
  const places = Object.values(WORKER.claude).map((place) => relative(WORKER.environment.HOME, place))
  for (const place of places) assert.ok(agents.includes(`"${place}"`), place)
})

test("the daemon does all its work with the oldest worker", async () => {
  await riley.start(DAEMON)
  const session = crypto.randomUUID()
  const place = { sandbox: riley.sandbox, folder: session }
  const folder = join(riley.folders.workspace, session)
  mkdirSync(folder, { recursive: true })
  writeFileSync(join(folder, "dot.png"), PICTURE)
  const uses = async (tool, input) => {
    const entries = await riley.turn(session, `tool: ${tool} ${JSON.stringify(input)}`)
    const results = entries.filter(({ type }) => type === "result")
    assert.ok(results.length && results.every(({ failed }) => !failed), JSON.stringify(results))
    return results.map(({ text }) => text).join("\n")
  }

  const seen = await riley.turn(session, "See this", [{ name: "dot.png", path: "dot.png", bytes: PICTURE.length }])
  assert.ok(riley.asked.some(({ text }) => text.includes(PICTURE.toString("base64"))), `the picture didn't arrive: ${JSON.stringify(seen)}`)
  await uses("write", { path: "note.txt", content: "Milk" })
  await uses("edit", { path: "note.txt", oldString: "Milk", newString: "Bread" })
  assert.match(await uses("read", { path: "note.txt" }), /Bread/)
  assert.match(await uses("shell", { command: "cat note.txt; echo $((40 + 2))", description: "Counts" }), /Bread\s*42/)

  const { status, body } = await riley.ask(`sessions/${session}/changes`, place)
  assert.equal(status, 200)
  assert.deepEqual(body.files.map(({ path, kind }) => `${kind} ${path}`), ["new note.txt"])

  await uses("shell", { command: "sleep 4247", description: "Waits", background: true })
  const waits = () => [...riley.running.keys()].filter(({ spawnargs }) => spawnargs.join(" ").includes("sleep 4247"))
  assert.equal(waits().length, 1)
  riley.answer = () => ({ hangs: true })
  const [count, sent] = [riley.asked.length, await riley.send(session, "Go on")]
  await until(() => riley.asked.length > count, () => riley.log)
  const stopped = await riley.ask(`sessions/${session}/stop`, { sandbox: riley.sandbox, prompts: [sent], after: 0 })
  assert.equal(stopped.status, 200)
  await until(() => !waits().length, () => riley.log)
  riley.answer = says

  assert.equal((await riley.ask("end")).status, 204)
  await riley.end(true)

  // Whatever the daemon can ask of a sandbox was part of this.
  const asks = [...read("../src/helper.ts").matchAll(/await ask\([\w.]+, \{ (\w+)/g)].map(([, name]) => name)
  assert.ok(asks.length >= 6, String(asks))
  assert.deepEqual([...riley.used].sort(), [...new Set(asks)].sort())
})

test("people sign in to Claude Code as the oldest worker starts it", () => {
  // The daemon looks where that worker puts both.
  const home = dirname(dirname(WORKER.claude.program))
  for (const [ours, theirs] of [[SDK, WORKER.claude.sdk], [CLAUDE, WORKER.claude.program]])
    assert.equal(relative(homedir(), ours), relative(home, theirs))
  const claude = join(riley.home, relative(home, WORKER.claude.program))
  mkdirSync(dirname(claude), { recursive: true })
  writeFileSync(join(dirname(claude), basename(WORKER.claude.sdk)), "")
  writeFileSync(claude, '#!/bin/sh\necho "Claude Code got: $*"\n')
  chmodSync(claude, 0o755)
  for (const words of WORKER.signIn) {
    const { stdout, stderr } = spawnSync(process.execPath, [DAEMON, ...words], { encoding: "utf8", env: riley.environment() })
    const own = words.slice(words.indexOf("auth")).join(" ")
    assert.ok(stdout.includes(`Claude Code got: ${own}\n`), `${stdout} ${stderr}`)
  }
})

test("the stand-in notices what the oldest worker doesn't know", async () => {
  // Field 5 of the end of a group of commands, and a request with number 99.
  for (const [index, hex] of ["42022a00", "9a0600"].entries()) {
    const body = Buffer.from(hex, "hex")
    const size = Buffer.alloc(4)
    size.writeUInt32BE(body.length)
    const socket = net.connect(Number(new URL(riley.proxy).port), "127.0.0.1")
    socket.on("error", () => {}).resume()
    socket.write(Buffer.concat([Buffer.from("CONNECT x.sandbox:80 HTTP/1.1\r\n\r\n"), size, body]))
    await until(() => riley.unknown.length === index + 1)
  }
  riley.unknown = []
})
