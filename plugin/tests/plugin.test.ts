import assert from "node:assert/strict"
import { mkdir, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises"
import { createServer as createWebServer } from "node:http"
import { type AddressInfo, createServer, type Socket } from "node:net"
import { dirname } from "node:path"
import { after, before, beforeEach, test } from "node:test"

import { Swarm } from "../../web/tests/swarm.ts"
import { machines, parseAddress } from "../src/server.ts"
import { Computer, freePort, type Terminal } from "./terminal.ts"

let swarm: Swarm
let laptop: Computer
let cookie = ""

/** Does something in Alex's browser. */
async function alex(method: string, path: string, body?: object) {
  const response = await fetch(`${swarm.url}/api${path}`, {
    method,
    headers: { cookie, "content-type": "application/json", "sec-fetch-site": "same-origin" },
    body: body && JSON.stringify(body),
  })
  const text = await response.text()
  assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
  cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
  return text && JSON.parse(text)
}

const devices = async () =>
  (await alex("GET", "/sign-ins")).filter((one: { device: string | null }) => one.device !== null)

/** Starts signing in, and returns the code that OpenCode shows. */
async function askForCode(terminal: Terminal) {
  await terminal.command("/swarm")
  await terminal.shows("Enter the address of the server.")
  await terminal.command(swarm.url)
  const [, code, address] = await terminal.shows(/Your code is ([A-Z]{4}-[A-Z]{4}) .*Open (\S+) in your browser/)
  assert.equal(address, `${swarm.url}/device`)
  return code
}

/** Runs a command on the laptop itself, which has nothing to do with the swarm. */
async function worksLocally(terminal: Terminal) {
  await terminal.type("!")
  await terminal.command("echo local-$((40 + 2))")
  await terminal.shows("local-42")
}

before(async () => {
  swarm = await Swarm.start()
  laptop = await Computer.start()
  await alex("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
  const [{ id: person }] = await alex("GET", "/people")
  const { id: host } = await alex("POST", "/hosts", { name: "Home server" })
  const { id: old } = await alex("POST", "/hosts", { name: "Old server" })
  await alex("POST", `/hosts/${host}/machines`, { name: "Linux containers", system: "linux" })
  await alex("POST", `/hosts/${host}/machines`, { name: "Not for Alex", system: "linux" })
  await alex("POST", `/hosts/${old}/machines`, { name: "Windows VMs", system: "windows" })
  for (const on of [host, old]) {
    const { machines } = await alex("GET", `/hosts/${on}`)
    for (const { id, name } of machines)
      if (name !== "Not for Alex") await alex("PUT", `/hosts/${on}/machines/${id}/access/person-${person}`)
  }
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  while (!(await alex("GET", `/hosts/${host}`)).online) await new Promise((wake) => setTimeout(wake, 100))
})

after(async () => {
  await laptop?.stop()
  await swarm?.stop()
})

beforeEach(() => rm(dirname(laptop.account), { recursive: true, force: true }))

test("only encrypted addresses are used, except on this computer", () => {
  for (const [typed, address] of [
    ["https://swarm.example", "https://swarm.example"],
    [" swarm.example/ ", "https://swarm.example"],
    ["HTTPS://Swarm.Example:8443", "https://swarm.example:8443"],
    ["localhost:8080", "http://localhost:8080"],
    ["http://127.0.0.1:8080", "http://127.0.0.1:8080"],
    ["http://[::1]:8080", "http://[::1]:8080"],
  ] as const)
    assert.equal(parseAddress(typed), address)
  for (const typed of [
    "http://swarm.example",
    "http://192.168.1.20:8080",
    "http://localhost.evil.example",
    "http://127.0.0.1.evil.example",
    "http://localhost@evil.example",
    "https://alex:secret@swarm.example",
    "https://swarm.example/other",
    "https://swarm.example?x",
    "file:///etc/passwd",
    "",
  ])
    assert.throws(() => parseAddress(typed), { name: "Error" }, typed)
})

test("the token never follows a redirect", async () => {
  const seen: string[] = []
  const elsewhere = createWebServer((request, response) => {
    seen.push(request.url ?? "")
    response.writeHead(302, { location: `http://localhost:${port}/taken` }).end()
  })
  await new Promise<void>((ready) => elsewhere.listen(0, "127.0.0.1", ready))
  const { port } = elsewhere.address() as AddressInfo
  try {
    await assert.rejects(machines(`http://127.0.0.1:${port}`, "secret"), /Can't reach/)
    assert.deepEqual(seen, ["/api/device/machines"])
  } finally {
    elsewhere.closeAllConnections()
    elsewhere.close()
  }
})

test("without a server, OpenCode works as usual", async () => {
  const terminal = await laptop.opencode()
  await worksLocally(terminal)
  assert.doesNotMatch(terminal.text(), /swarm/i)
  await assert.rejects(stat(laptop.account), { code: "ENOENT" })
  await terminal.close()
})

test("Alex connects, sees the machines and signs out", async () => {
  let terminal = await laptop.opencode()
  await terminal.command("/swarm")
  await terminal.shows("Enter the address of the server.")
  await terminal.command("http://swarm.example")
  await terminal.shows("Use an address that starts with https://")
  await terminal.escape()
  await terminal.hides("Connect to your swarm")

  const code = await askForCode(terminal)
  await alex("POST", "/device-requests/answer", { code, approve: true })
  // By itself, without another command.
  await terminal.shows("Machines for alex")
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.shows(/Windows VMs Windows Offline/)
  assert.doesNotMatch(terminal.text(), /Not for Alex/)

  // Only Alex's account on the laptop can read the token.
  const folder = dirname(laptop.account)
  assert.equal((await stat(folder)).mode & 0o777, 0o700)
  assert.equal((await stat(laptop.account)).mode & 0o777, 0o600)
  assert.deepEqual(await readdir(folder), ["device.json"])
  const { token } = JSON.parse(await readFile(laptop.account, "utf8"))
  assert.doesNotMatch(terminal.text(), new RegExp(token))
  await terminal.close()

  // Once is enough, and local work goes on next to it.
  terminal = await laptop.opencode()
  await worksLocally(terminal)
  await terminal.command("/swarm")
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.enter()
  await terminal.shows("An administrator hasn't chosen")
  await terminal.escape()
  await terminal.hides("An administrator hasn't chosen")
  await terminal.shows("local-42")

  assert.equal((await devices()).length, 1)
  await terminal.command("/swarm")
  await terminal.shows("Sign out ctrl+o")
  await terminal.type("\x0f")
  await terminal.shows("Sign out of the swarm?")
  await terminal.enter()
  await terminal.shows("Signed out of the swarm.")
  assert.deepEqual(await devices(), [])
  assert.deepEqual(await readdir(folder), [])
  const old = await fetch(`${swarm.url}/api/device/machines`, { headers: { authorization: `Bearer ${token}` } })
  assert.equal(old.status, 401)
  await terminal.close()
})

test("the token isn't saved in a folder that leads elsewhere", async () => {
  await mkdir(dirname(dirname(laptop.account)), { recursive: true })
  await symlink(laptop.home, dirname(laptop.account))
  const terminal = await laptop.opencode()
  await terminal.command("/swarm")
  await terminal.shows("Enter the address of the server.")
  await terminal.command(swarm.url)
  await terminal.shows("isn't your own folder")
  await terminal.close()
})

test("a refused device stays out", async () => {
  const terminal = await laptop.opencode()
  await alex("POST", "/device-requests/answer", { code: await askForCode(terminal), approve: false })
  await terminal.shows("You refused this device in the browser.")
  await assert.rejects(stat(laptop.account), { code: "ENOENT" })
  await terminal.close()
})

test("signing in doesn't interrupt local work, and ending it in the browser shows", async () => {
  const terminal = await laptop.opencode()
  const code = await askForCode(terminal)
  await terminal.escape()
  await terminal.hides("Your code is")
  await terminal.command("/swarm")
  await terminal.shows(code!)
  await terminal.escape()
  await alex("POST", "/device-requests/answer", { code, approve: true })
  await terminal.shows("Signed in to the swarm as alex.")
  await worksLocally(terminal)

  const [device] = await devices()
  await alex("DELETE", `/sign-ins/${device.id}`)
  await terminal.command("/swarm")
  await terminal.shows("This device was signed out")
  await assert.rejects(stat(laptop.account), { code: "ENOENT" })
  await terminal.close()
})

test("a server that is offline or never answers doesn't get in the way", async () => {
  const connections: Socket[] = []
  const silent = createServer((socket) => void connections.push(socket.on("error", () => {})))
  await new Promise<void>((ready) => silent.listen(0, "127.0.0.1", ready))
  const signedInTo = async (port: number) => {
    await mkdir(dirname(laptop.account), { recursive: true })
    const account = { server: `http://127.0.0.1:${port}`, username: "alex", token: "secret" }
    await writeFile(laptop.account, JSON.stringify(account), { mode: 0o600 })
  }
  try {
    await signedInTo((silent.address() as AddressInfo).port)
    let terminal = await laptop.opencode()
    await worksLocally(terminal)
    assert.equal(connections.length, 0, "starting OpenCode contacted the server")
    await terminal.command("/swarm")
    await terminal.shows("Asking the swarm's server")
    assert.equal(connections.length, 1)
    // The prompt still works while it waits.
    await terminal.type("typed meanwhile")
    await terminal.shows("typed meanwhile", 2_000)
    await terminal.shows("Can't reach http://127.0.0.1")
    await terminal.shows("Your local work isn't affected.")
    await terminal.close()

    await signedInTo(await freePort())
    terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("Can't reach http://127.0.0.1")
    await terminal.escape()
    await terminal.hides("Can't reach")
    await worksLocally(terminal)
    // Signing out works too, and says what is left to do.
    await terminal.command("/swarm-sign-out")
    await terminal.shows("Sign out of the swarm?")
    await terminal.enter()
    await terminal.shows("Signed out here only")
    await assert.rejects(stat(laptop.account), { code: "ENOENT" })
    await terminal.close()
  } finally {
    for (const socket of connections) socket.destroy()
    silent.close()
  }
})
