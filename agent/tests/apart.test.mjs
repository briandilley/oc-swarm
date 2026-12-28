// The daemon where others use the same computer, such as in an account of its own. Everybody there
// could open its ports, so it has none.

import assert from "node:assert/strict"
import { chmodSync, existsSync, mkdirSync, statSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { dirname, join } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { Whole } from "./whole.mjs"

const DAEMON = fileURLToPath(new URL("../../target/sandbox/agent-daemon.mjs", import.meta.url))

const alex = new Whole({ apart: true })
before(() => alex.open())
after(() => alex.close())

const opens = (port) =>
  new Promise((resolve) => {
    const socket = net.connect(port, "127.0.0.1", () => resolve(true) ?? socket.destroy())
    socket.on("error", () => resolve(false))
  })

test("sessions work through sockets that only its own account can open", async () => {
  const folder = dirname(alex.sockets.SWARM_AGENT_SOCKET)
  // As if somebody had opened it by mistake.
  mkdirSync(folder)
  chmodSync(folder, 0o777)
  await alex.start(DAEMON)
  assert.equal(statSync(folder).mode & 0o777, 0o700)
  assert.equal(await opens(alex.port), false)

  const session = crypto.randomUUID()
  mkdirSync(join(alex.folders.workspace, session))
  // The first prompt gets more around it, which the stand-in for the AI doesn't expect.
  await alex.turn(session, "Hello")
  await alex.turn(session, 'tool: write {"path":"note.txt","content":"Milk"}')
  const entries = await alex.turn(session, 'tool: shell {"command":"cat note.txt; echo $((40 + 2))","description":"Counts"}')
  assert.match(entries.find(({ type }) => type === "result").text, /Milk\s*42/)
  const { status, body } = await alex.ask(`sessions/${session}/changes`, { sandbox: alex.sandbox, folder: session })
  assert.equal(status, 200)
  assert.deepEqual(body.files.map(({ path }) => path), ["note.txt"])

  // One that crashes leaves its socket there.
  await alex.end(true)
  assert.ok(existsSync(alex.sockets.SWARM_AGENT_SOCKET))
  await alex.start(DAEMON)
  assert.match((await alex.turn(session, "Go on")).find(({ type }) => type === "text").text, /Heard/)
})

test("shared models are asked for through the same socket", async () => {
  const socket = join(alex.top, "models")
  let heard
  const server = http.createServer((request, response) => {
    heard = [request.url, request.headers.host]
    response.end()
  })
  await new Promise((resolve) => server.listen(socket, resolve))
  Object.assign(process.env, { SWARM_AGENT_SOCKET: join(alex.top, "unused"), SWARM_LOGINS: socket })
  const { through } = await import("../src/worker.ts")
  await new Promise((resolve) => http.get(through("models.swarm", "/v1/models"), (answer) => answer.resume().on("end", resolve)))
  server.close()
  // The worker takes requests in the form for proxies.
  assert.deepEqual(heard, ["http://models.swarm/v1/models", "models.swarm"])
})
