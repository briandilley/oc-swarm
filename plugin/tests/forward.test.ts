import assert from "node:assert/strict"
import { execFile, execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import { createServer, type RequestListener, type ServerResponse } from "node:http"
import { createServer as createSecureServer } from "node:https"
import { type AddressInfo, connect, createServer as createListener, type Socket } from "node:net"
import { networkInterfaces, tmpdir } from "node:os"
import { join } from "node:path"
import { type TestContext, test } from "node:test"
import type { Duplex } from "node:stream"
import { setTimeout as sleep } from "node:timers/promises"
import { promisify } from "node:util"

import { lookAt } from "../src/certificate.ts"
import { Forwards } from "../src/forward.ts"
import { Link } from "../src/link.ts"
import { VERSION } from "../src/server.ts"

type Program = (socket: Duplex) => void

async function until(what: () => unknown, patience = 10_000) {
  const end = Date.now() + patience
  while (!(await what())) {
    if (Date.now() > end) throw new Error(`never happened: ${what}`)
    await sleep(20)
  }
}

const listen = (server: { listen: (port: number, host: string, ready: () => void) => unknown; address: () => unknown }) =>
  new Promise<number>((ready) => server.listen(0, "127.0.0.1", () => ready((server.address() as AddressInfo).port)))

/** The swarm's server as far as forwarding needs it. `programs` are what listens in the sandbox. */
function standIn(programs: Map<number, Program>) {
  const open = new Map<string, number>()
  const watching = new Map<string, ServerResponse>()
  const seen = { asked: [] as string[], tokens: new Set<string | undefined>(), sockets: new Set<Duplex>() }
  let next = 0
  const answer: RequestListener = async (request, response) => {
    seen.asked.push(`${request.method} ${request.url}`)
    seen.tokens.add(request.headers.authorization)
    response.setHeader("swarm-device-version", VERSION)
    let text = ""
    for await (const part of request) text += part
    const id = request.url!.split("/")[4] ?? ""
    if (request.method === "POST") {
      const id = `f${next++}`
      open.set(id, JSON.parse(text).port)
      return response.end(JSON.stringify({ id }))
    }
    if (!open.has(id)) return response.writeHead(404).end('{"error":"This doesn\'t exist."}')
    if (request.method === "GET") return void watching.set(id, response)
    open.delete(id)
    response.writeHead(204).end()
  }
  const upgrade = (request: { url?: string; headers: Record<string, unknown> }, socket: Duplex) => {
    seen.tokens.add(request.headers.authorization as string)
    seen.sockets.add(socket)
    socket.on("error", () => {}).on("close", () => seen.sockets.delete(socket))
    const id = request.url!.split("/")[4]!
    const program = programs.get(open.get(id) ?? 0)
    if (request.headers.upgrade !== "swarm-forward" || !program) {
      const body = JSON.stringify({ error: `Nothing answers on port ${open.get(id)}.\u001b[2J` })
      return socket.end(`HTTP/1.1 502 Bad Gateway\r\ncontent-type: application/json\r\ncontent-length: ${body.length}\r\n\r\n${body}`)
    }
    socket.write("HTTP/1.1 101 Switching Protocols\r\nconnection: Upgrade\r\nupgrade: swarm-forward\r\n\r\n")
    program(socket)
  }
  /** What was upgraded doesn't belong to the web server any more. */
  const stop = (server: { closeAllConnections: () => void; close: () => void }) => {
    server.closeAllConnections()
    server.close()
    for (const socket of seen.sockets) socket.destroy()
  }
  return { open, watching, seen, answer, upgrade, stop }
}

async function place(context: TestContext) {
  const programs = new Map<number, Program>()
  const swarm = standIn(programs)
  const server = createServer({ highWaterMark: 1 << 16 }, swarm.answer)
  server.on("upgrade", swarm.upgrade)
  const told: string[] = []
  const account = { server: `http://127.0.0.1:${await listen(server)}`, username: "alex", token: "secret" }
  const forwards = new Forwards({
    link: new Link(() => {}),
    load: async () => account,
    request: (account, ask) => ask(account),
    changed: () => {},
    tell: (title, why) => void told.push(`${title}: ${why}`),
  })
  context.after(() => {
    forwards.closeAll()
    swarm.stop(server)
  })
  return { ...swarm, server, programs, told, forwards }
}

const visit = (port: number, host = "127.0.0.1") => connect({ host, port, allowHalfOpen: true })
const all = async (socket: Socket) => {
  let text = ""
  for await (const part of socket) text += part
  socket.destroy()
  return text
}
/** Whether something listens there. */
const answers = (port: number, host?: string) =>
  new Promise<boolean>((done) => {
    const socket = visit(port, host)
    socket.on("connect", () => (socket.destroy(), done(true))).on("error", () => done(false))
  })
const ended = (socket: Socket) =>
  new Promise<void>((done) => {
    const over = () => (socket.destroy(), done())
    socket.on("error", over).on("end", over).on("close", over).resume()
  })

/** A number that nothing here uses. */
async function unused() {
  const listener = createListener()
  const port = await listen(listener)
  await new Promise((closed) => listener.close(closed))
  return port
}

test("a port of a sandbox is at the same number here, and only on this computer", async (context) => {
  const { programs, forwards, seen } = await place(context)
  const port = await unused()
  programs.set(port, (socket) => {
    socket.write("welcome ")
    socket.pipe(socket)
  })
  const one = await forwards.open("sandbox", port)
  assert.equal(one.local, port)
  // The stand-in is at 127.0.0.1 too, and browsers share cookies between ports.
  assert.equal(one.address, `localhost:${port}`)
  assert.deepEqual(forwards.now(), [one])
  for (const { address, internal } of Object.values(networkInterfaces()).flatMap((all) => all ?? []))
    if (!internal && !address.startsWith("fe80")) assert.equal(await answers(port, address), false, address)
  assert.equal(await answers(port, "::1"), false)

  const socket = visit(port)
  socket.end("hello")
  assert.equal(await all(socket), "welcome hello")
  assert.deepEqual([...seen.tokens], ["Bearer secret"])
})

test("a number that something here uses isn't taken away from it", async (context) => {
  const { forwards, programs } = await place(context)
  for (const host of ["127.0.0.1", "::1"]) {
    const own = createListener((socket) => void socket.on("error", () => {}).end("mine"))
    const port = await new Promise<number>((ready) => own.listen(0, host, () => ready((own.address() as AddressInfo).port)))
    context.after(() => own.close())
    programs.set(port, (socket) => socket.end("theirs"))
    const { local } = await forwards.open("sandbox", port)
    assert.notEqual(local, port, host)
    assert.equal(await all(visit(local)), "theirs")
    assert.equal(await all(visit(port, host)), "mine")
  }
})

test("a program that answers after everything arrived is heard", async (context) => {
  const { forwards, programs } = await place(context)
  programs.set(1, (socket) => {
    let size = 0
    socket.on("data", (part) => (size += part.length)).on("end", () => socket.end(`${size}`))
  })
  const { local } = await forwards.open("sandbox", 1)
  const socket = visit(local)
  socket.end(Buffer.alloc(5_000_000))
  assert.equal(await all(socket), "5000000")
})

test("a program can start later or again, and OpenCode knows why nothing answers", async (context) => {
  const { forwards, programs } = await place(context)
  const { local, port } = await forwards.open("sandbox", 3)
  await ended(visit(local))
  assert.equal(forwards.now()[0]!.problem, `Nothing answers on port ${port}.`)
  programs.set(3, (socket) => socket.end("started"))
  assert.equal(await all(visit(local)), "started")
  assert.equal(forwards.now()[0]!.problem, "")
})

test("closing a port cuts its connections on both sides", async (context) => {
  const { forwards, programs, seen, open } = await place(context)
  programs.set(4, (socket) => {
    socket.write("hi")
    socket.on("end", () => socket.destroy()).resume()
  })
  const [one, other] = [await forwards.open("sandbox", 4), await forwards.open("sandbox", 4)]
  const [socket, stays] = [visit(one.local), visit(other.local)]
  await Promise.all([socket, stays].map((one) => new Promise((heard) => one.once("data", heard))))
  assert.equal(seen.sockets.size, 2)
  forwards.close(one.id)
  await ended(socket)
  await until(() => seen.sockets.size === 1 && !open.has(one.id))
  assert.equal(await answers(one.local), false)
  assert.equal(stays.destroyed, false)
  // A program here that goes away ends it in the sandbox too.
  stays.destroy()
  await until(() => seen.sockets.size === 0)
  forwards.closeAll()
  assert.deepEqual(forwards.now(), [])
  await until(() => !open.size)
})

test("a port closes here once the server closed it, and says why", async (context) => {
  const { forwards, programs, watching, told, open, server } = await place(context)
  programs.set(5, (socket) => void socket.write("hi"))
  const ends = async (how: (id: string) => void, why: string) => {
    const { id, local } = await forwards.open("sandbox", 5)
    const socket = visit(local)
    await new Promise((heard) => socket.once("data", heard))
    await until(() => watching.has(id))
    how(id)
    await ended(socket)
    await until(() => told.length)
    assert.equal(told.pop(), `Port 5 is closed: ${why}`)
    assert.equal(await answers(local), false)
    assert.deepEqual(forwards.now(), [])
  }
  const say = (id: string, answer: object) => watching.get(id)!.end(JSON.stringify(answer))
  await ends((id) => say(id, { open: false, because: "This sandbox isn't running." }), "This sandbox isn't running.")
  await ends((id) => watching.get(id)!.writeHead(401).end("{}"), "This device was signed out.")
  // It restarted, and lost the connection first.
  await ends((id) => {
    open.delete(id)
    server.closeAllConnections()
  }, "The server doesn't know it any more, for example because it restarted.")
})

test("a port survives a server that can't be reached for a while", async (context) => {
  const { forwards, programs, watching, told, server } = await place(context)
  programs.set(6, (socket) => void socket.end("hi"))
  const { id, local } = await forwards.open("sandbox", 6)
  await until(() => watching.has(id))
  const { port } = server.address() as AddressInfo
  const closed = new Promise((done) => server.close(done))
  server.closeAllConnections()
  await closed
  await ended(visit(local))
  assert.equal(forwards.now()[0]!.problem, "Can't reach the server.")
  await new Promise<void>((ready) => server.listen(port, "127.0.0.1", ready))
  assert.equal(await all(visit(local)), "hi")
  assert.equal(forwards.now()[0]!.problem, "")
  assert.deepEqual(told, [])
})

test("in OpenCode, only the right server ever gets something", async (context) => {
  const folder = await mkdtemp(join(tmpdir(), "forward-"))
  const programs = new Map<number, Program>([
    [1, (socket) => {
      const hash = createHash("sha256")
      socket.on("data", (part) => hash.update(part)).on("end", () => socket.end(hash.digest("hex")))
    }],
    [2, (socket) => void socket.end(Buffer.alloc(30_000_000, "0123456789"))],
  ])
  const start = async (name: string) => {
    const files = ["-keyout", join(folder, `${name}-key`), "-out", join(folder, name)]
    const names = ["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"]
    execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", ...names, ...files], { stdio: "ignore" })
    const swarm = standIn(programs)
    const tls = { key: await readFile(join(folder, `${name}-key`)), cert: await readFile(join(folder, name)) }
    const server = createSecureServer(tls, swarm.answer)
    server.on("upgrade", swarm.upgrade)
    const heard: string[] = []
    server.on("secureConnection", (socket) => socket.on("data", (data) => heard.push(`${data}`.slice(0, 20))))
    context.after(() => swarm.stop(server))
    return { address: `https://localhost:${await listen(server)}`, heard }
  }
  context.after(() => rm(folder, { recursive: true, force: true }))
  const [ours, other] = [await start("ours"), await start("other")]
  const { fingerprint } = await lookAt(ours.address)
  const opencode = join(import.meta.dirname, "../node_modules/.bin/opencode")
  const script = join(import.meta.dirname, "forwarding.ts")
  for (const checks of ["1", "0"]) {
    // The runtime inside the real OpenCode runs this instead of OpenCode.
    const env = {
      ...process.env,
      BUN_BE_BUN: "1",
      NODE_TLS_REJECT_UNAUTHORIZED: checks,
      NODE_EXTRA_CA_CERTS: join(folder, "ours"),
    }
    const run = promisify(execFile)(opencode, [script, ours.address, other.address, fingerprint], { env, timeout: 60_000 })
    assert.deepEqual(JSON.parse((await run).stdout), {
      up: true, down: true, impostor: "Impostor", trusted: "connected", otherName: true, unknown: true,
    })
  }
  assert.deepEqual(other.heard, [])
  assert.ok(ours.heard.length)
})
