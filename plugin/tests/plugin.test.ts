import assert from "node:assert/strict"
import { mkdir, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises"
import { createServer as createWebServer } from "node:http"
import { type AddressInfo, createServer, type Socket } from "node:net"
import { dirname } from "node:path"
import { after, before, beforeEach, test } from "node:test"

import { Swarm } from "../../web/tests/swarm.ts"
import { machines, parseAddress } from "../src/server.ts"
import { plain, safe } from "../src/text.ts"
import { Computer, freePort, type Terminal } from "./terminal.ts"

let swarm: Swarm
let laptop: Computer
/** The machine where agents can work. */
let machine = ""

/** Someone's browser. */
function browser() {
  let cookie = ""
  const send = (method: string, path: string, body?: object) =>
    fetch(`${swarm.url}/api${path}`, {
      method,
      headers: { cookie, "content-type": "application/json", "sec-fetch-site": "same-origin" },
      body: body && JSON.stringify(body),
    })
  const change = async (method: string, path: string, body?: object) => {
    const response = await send(method, path, body)
    const text = await response.text()
    assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
    cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
    return text && JSON.parse(text)
  }
  return Object.assign(change, { send })
}
const alex = browser()
const riley = browser()

/** Waits until the agent asks something, and allows it. */
async function allow(session: string) {
  const { body } = await alex.send("GET", `/sessions/${session}/entries?after=0`)
  const open = new Set<string>()
  let text = ""
  let ready = false
  for await (const part of body!.pipeThrough(new TextDecoderStream())) {
    const lines = (text + part).split("\n")
    text = lines.pop()!
    for (const line of lines) {
      const { type, id } = JSON.parse(line)
      if (type === "asks") open.add(id)
      if (type === "settled") open.delete(id)
      ready ||= type === "ready"
    }
    const [question] = open
    if (!ready || !question) continue
    return alex("POST", `/sessions/${session}/questions/${encodeURIComponent(question)}`, { answer: "once" })
  }
  throw new Error("the agent never asked")
}

/** An AI connection to the stand-in, which has no certificate. */
async function connectAi(person: typeof alex, name: string) {
  const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
  const { id } = await person("POST", "/ai-connections", { name, ...service })
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1'")
  return id as string
}

async function signIn(terminal: Terminal) {
  await alex("POST", "/device-requests/answer", { code: await askForCode(terminal), approve: true })
  await terminal.shows("Remote sessions")
  await terminal.hides("Your code is")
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

/** As if Alex had signed in to another server before. */
async function signedInTo(port: number) {
  await mkdir(dirname(laptop.account), { recursive: true })
  const account = { server: `http://127.0.0.1:${port}`, username: "alex", token: "secret" }
  await writeFile(laptop.account, JSON.stringify(account), { mode: 0o600 })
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
  await alex("POST", `/hosts/${host}/machines`, { name: "Not set up", system: "linux" })
  await alex("POST", `/hosts/${host}/machines`, { name: "Not for Alex", system: "linux" })
  await alex("POST", `/hosts/${old}/machines`, { name: "Windows VMs", system: "windows" })
  for (const on of [host, old]) {
    const { machines } = await alex("GET", `/hosts/${on}`)
    for (const { id, name } of machines)
      if (name !== "Not for Alex") await alex("PUT", `/hosts/${on}/machines/${id}/access/person-${person}`)
  }
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  while (!(await alex("GET", `/hosts/${host}`)).online) await new Promise((wake) => setTimeout(wake, 100))
  const { machines } = await alex("GET", `/hosts/${host}`)
  machine = machines.find(({ name }: { name: string }) => name === "Linux containers").id
  const sandboxes = { backend: "docker", image: "alpine:3.20", cpuMillis: 500, memoryMb: 128 }
  await alex("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes })
  // Riley uses the same machine.
  const { id: other } = await alex("POST", "/people", { username: "riley" })
  const { link } = await alex("POST", `/people/${other}/link`)
  await riley("POST", new URL(link).pathname, { username: "", password: "correct horse battery" })
  await alex("PUT", `/hosts/${host}/machines/${machine}/access/person-${other}`)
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
    await assert.rejects(machines({ server: `http://127.0.0.1:${port}`, token: "secret" }), /Can't reach/)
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
  await terminal.shows("No remote sessions yet.")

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
  await terminal.shows("No remote sessions yet.")
  await terminal.shows("local-42")
  await terminal.escape()
  await terminal.hides("No remote sessions yet.")

  assert.equal((await devices()).length, 1)
  await terminal.command("/swarm-sign-out")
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

test("Alex works with a remote agent next to local work", async () => {
  const terminal = await laptop.opencode()
  await worksLocally(terminal)
  await signIn(terminal)
  await terminal.escape()

  // Someone without a connection learns what to do.
  await terminal.command("/swarm-new")
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.shows(/Not set up Linux Can't be used/)
  await terminal.shows(/Windows VMs Windows Offline/)
  assert.doesNotMatch(terminal.text(), /Not for Alex/)
  await terminal.capture("machines")
  await terminal.type("Not set")
  await terminal.enter()
  await terminal.shows("Not set up can't be used")
  await terminal.shows("An administrator hasn't chosen")
  await terminal.capture("machine-unavailable")
  await terminal.enter()
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.type("Windows")
  await terminal.enter()
  await terminal.shows("Windows VMs can't be used")
  await terminal.enter()
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.enter()
  await terminal.shows("No AI connections yet")
  await terminal.escape()

  await connectAi(alex, "Work")
  await connectAi(riley, "Riley's own")
  await terminal.command("/swarm-new")
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.enter()
  await terminal.shows("Which AI connection should it use? ")
  await terminal.shows("Work")
  assert.doesNotMatch(terminal.text(), /Riley/)
  await terminal.enter()
  await terminal.shows("You can still type a model's name.")
  await terminal.command("test-model")
  await terminal.shows("New remote session")
  await terminal.type("$ uname; echo from-the-sandbox")
  await terminal.type("\n")
  await terminal.type("This is **Linux** ... and `all` is done")
  await terminal.capture("new-session")
  await terminal.enter()

  // Everything appears as it happens.
  await terminal.shows(/Remote on Linux containers · test-model/)
  await terminal.shows("The agent asks before it does this:", 90_000)
  await terminal.capture("asks")
  const [{ id }] = await alex("GET", "/sessions")
  await terminal.shows(`${swarm.url}/sessions/${id}`)
  await allow(id)
  await terminal.shows(/Run uname; echo from-the-sandbox Linux from-the-sandbox/)
  await terminal.shows(/This is Linux(?! and)/)
  await terminal.shows("Working…")
  await terminal.capture("session-working")
  swarm.finishReply()
  await terminal.shows("This is Linux and all is done")
  await terminal.shows(/Checking the kernel ● Ready/)
  await terminal.capture("session")

  // Local work is where it was, in the same OpenCode.
  await terminal.escape()
  await terminal.shows("local-42")
  assert.doesNotMatch(terminal.text(), /Remote on/)
  await terminal.type("!")
  await terminal.command("echo again-$((40 + 3))")
  await terminal.shows("again-43")

  const theirs = await connectAi(riley, "Another")
  await riley("POST", "/sessions", { machineId: machine, aiConnectionId: theirs, model: "test-model", text: "Riley's work" })
  await terminal.command("/swarm")
  await terminal.shows(/Checking the kernel .*● Ready · Linux containers/)
  await terminal.shows("again-43")
  assert.equal(terminal.text().match(/·\s+Linux\s+containers/g)?.length, 1)
  await terminal.capture("panel")
  await terminal.enter()
  await terminal.shows("This is Linux and all is done")
  // OpenCode's own commands work here too, and typing goes on after them.
  await terminal.type("\x10")
  await terminal.shows("Search commands")
  await terminal.escape()
  await terminal.hides("Search commands")
  await terminal.command("Still here")
  await terminal.shows(/Still here .*Still here .*Ask for something else/)
  await terminal.capture("follow-up")
  await terminal.tab()
  await terminal.shows(/Remote sessions Checking the kernel/)
  await terminal.enter()
  await terminal.shows("Ask for something else")

  // It ends in the browser, and the plugin notices by itself.
  const [device] = await devices()
  await alex("DELETE", `/sign-ins/${device.id}`)
  await terminal.shows("This device was signed out")
  await terminal.escape()
  await terminal.shows("again-43")
  await terminal.close()
})

test("a model comes from the list, and a lost answer doesn't start two agents", async () => {
  // What the real server only does with a real AI service, or when a connection breaks.
  const asked: unknown[] = []
  const answers: Record<string, unknown> = {
    "/sessions": [],
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null }],
    "/ai-connections": [{ id: "a", name: "Work" }],
    "/ai-connections/a/models": [{ id: "small-1", name: "Small" }, { id: "large-1", name: "Large" }],
  }
  const server = createWebServer(async (request, response) => {
    if (request.method === "GET")
      return response.end(JSON.stringify(answers[request.url!.replace("/api/device", "")]))
    let body = ""
    for await (const part of request) body += part
    asked.push(JSON.parse(body))
    response.destroy()
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((server.address() as AddressInfo).port)
    const terminal = await laptop.opencode()
    await terminal.command("/swarm-new")
    await terminal.shows("Somewhere")
    await terminal.enter()
    await terminal.shows("Which AI connection")
    await terminal.enter()
    await terminal.shows(/Small small-1 .*Large large-1/)
    await terminal.capture("models")
    await terminal.type("Lar")
    await terminal.enter()
    await terminal.shows("Model large-1")
    await terminal.command("Do it once")
    await terminal.shows("It may have started anyway, so look at your remote sessions first.")
    // What was typed is still there.
    await terminal.shows("Do it once")
    assert.deepEqual(asked, [{ machineId: "m", aiConnectionId: "a", model: "large-1", text: "Do it once" }])
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("nothing that arrives can control the terminal", async () => {
  const aiConnectionId = await connectAi(alex, "Hostile")
  const osc = "\x1b]0;owned\x07"
  const text = `$ printf 'one\\033]0;owned\\007\\033[2Jtwo'\nReply ${osc}\x1b[31m\x9b2Jends \u202ehere [file](file:///etc/passwd)`
  const { id } = await alex("POST", "/sessions", { machineId: machine, aiConnectionId, model: "test-model", text })
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.enter()
  await terminal.shows("The agent asks before it does this:", 90_000)
  await allow(id)
  await terminal.shows(/onetwo/)
  await terminal.shows(/Reply (2J)?ends here/)
  for (const sequence of ["owned\x07", "\x1b]0;owned", "\x1b[2Jtwo", "\x9b", "\u202e"])
    assert.ok(!terminal.raw.includes(sequence), JSON.stringify(sequence))
  // Links only lead to web pages.
  assert.doesNotMatch(terminal.raw, /\x1b\]8;[^;]*;file/)
  await terminal.close()
})

test("answers become plain text, and what an agent does stays exact", () => {
  assert.equal(plain("a\x1b[1;31mred\x1b[0m\r\nb\x1b]8;;https://evil.example\x1b\\link\x07\x00\tc"), "ared\nblink\tc")
  // Without an end, nothing after it disappears.
  assert.equal(plain("\x1b]52;c;secret and the rest"), "52;c;secret and the rest")
  assert.deepEqual(safe({ title: "a\x1b[2Jb", number: 3, input: { "com\x1bmand": "rm\x1b[8m -rf \u202e" }, waiting: [{ text: "\x9bx" }] }), {
    title: "ab",
    number: 3,
    input: { "com⟨U+001B⟩mand": "rm⟨U+001B⟩[8m -rf ⟨U+202E⟩" },
    waiting: [{ text: "x" }],
  })
})
