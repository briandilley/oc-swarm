import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { randomUUID } from "node:crypto"
import { mkdir, readdir, readFile, rm, stat, symlink, utimes, writeFile } from "node:fs/promises"
import { createServer as createWebServer, type RequestListener } from "node:http"
import { createServer as createSecureServer } from "node:https"
import { type AddressInfo, connect, createServer, type Socket } from "node:net"
import { homedir } from "node:os"
import { dirname, join } from "node:path"
import { after, before, beforeEach, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { onQemu, Swarm } from "../../web/tests/swarm.ts"
import { inParts } from "../src/changes.ts"
import { add, EMPTY, newest } from "../src/conversation.ts"
import { machines, parseAddress, VERSION } from "../src/server.ts"
import { inLine, plain, safe } from "../src/text.ts"
import { Cable } from "./cable.ts"
import { Elsewhere } from "./elsewhere.ts"
import { Login } from "./login.ts"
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

/** Waits until something is so. A test that waited forever would hold up all others. */
async function eventually(what: string, isSo: () => Promise<boolean> | boolean) {
  for (const deadline = Date.now() + 90_000; !(await isSo()); await sleep(100))
    if (Date.now() > deadline) throw new Error(`this never happened: ${what}`)
}

/** Waits until the agent asks something, and allows it. */
async function allow(session: string) {
  const deadline = Date.now() + 90_000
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
    // The server says something every few seconds, also if nothing happens.
    if (Date.now() > deadline) break
    if (!ready || !question) continue
    return alex("POST", `/sessions/${session}/questions/${encodeURIComponent(question)}`, { answer: "once" })
  }
  throw new Error("the agent never asked")
}

/** An AI connection to the stand-in, which has no certificate. */
async function connectAi(person: typeof alex, name: string) {
  const service = { provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
  const { id } = await person("POST", "/ai-connections", { name, ...service })
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
  return id as string
}

/** One for all tests that don't need their own. */
let shared: Promise<string> | undefined
const work = () => (shared ??= connectAi(alex, "Work"))

async function signIn(terminal: Terminal, address = swarm.url) {
  await alex("POST", "/device-requests/answer", { code: await askForCode(terminal, address), approve: true })
  // By itself, without another command.
  await terminal.shows("Remote agents")
  await terminal.escape()
  await terminal.hides("Remote agents")
}

/** Signs in, and shows the list on the swarm's own page. */
async function signInOnPage(terminal: Terminal, address = swarm.url) {
  await signIn(terminal, address)
  await terminal.command("/swarm-pages")
  await terminal.shows("Remote sessions")
}

/** Opens a session of the machine as one of OpenCode's. Its title has to be the only one of its kind. */
async function openSession(terminal: Terminal, title: string) {
  await terminal.command("/swarm")
  await terminal.shows("Remote agents")
  await terminal.shows(title)
  await terminal.type(title)
  await terminal.enter()
  await terminal.hides("Remote agents")
  // A question takes the place of the line with the agent and its model.
  await terminal.shows(/Linux Containers · |Allow once/i)
}

/** Starts a session on the machine with /swarm. Types the name of a model that the service doesn't list. */
async function startHere(terminal: Terminal, connection: string, model: string, isListed = false) {
  await terminal.command("/swarm")
  await terminal.shows("Remote agents")
  await terminal.shows(/Linux containers Linux, Through the proxy/)
  await terminal.command("Linux containers")
  await terminal.shows("Which AI connection should it use?")
  await terminal.command(connection)
  await terminal.shows(`Model for ${connection}`)
  if (!isListed) {
    await terminal.shows("You can still type a model's name.")
    // Instead of the last one, if there was any.
    await terminal.type("\x15")
  }
  await terminal.command(model)
  await terminal.shows("New session on Linux containers")
  await terminal.enter()
  await terminal.shows(/Linux Containers · /i)
}

/** Chooses another model for the session on the screen, whose next prompt then asks whether to go on with it. */
async function goOnWith(terminal: Terminal, model: string, prompt: string) {
  await terminal.command("/models")
  await terminal.shows("Search models")
  await terminal.type(model)
  await terminal.shows(model)
  await terminal.enter()
  await terminal.hides("Search models")
  await terminal.command(prompt)
  await terminal.shows(`Go on with ${model}?`)
  await terminal.answer("\r")
}

const devices = async () =>
  (await alex("GET", "/sign-ins")).filter((one: { device: string | null }) => one.device !== null)

/** Starts signing in, and returns the code that OpenCode shows. */
async function askForCode(terminal: Terminal, server = swarm.url) {
  await terminal.command("/swarm")
  await terminal.shows("Enter the address of the server.")
  await terminal.command(server)
  const [, code, address] = await terminal.shows(/Your code is ([A-Z]{4}-[A-Z]{4}) .*Open (\S+) in your browser/)
  assert.equal(address, `${server}/device`)
  return code
}

/** The personal sandboxes of someone who set up a machine. */
const MINE = [{ id: "s", unavailable: null }]

/** A server that does what a test needs at the right moment. */
const standIn = (handle: RequestListener) =>
  createWebServer((request, response) => {
    response.setHeader("swarm-device-version", VERSION)
    // The plugin asks for these at any time.
    if (request.url === "/api/device/shared-models") return void response.end("[]")
    handle(request, response)
  })

/** How the AI calls every session, unless a test needs to find its own. */
const usualTitle = "Checking the kernel"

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
  await eventually("the host is online", async () => (await alex("GET", `/hosts/${host}`)).online)
  const { machines } = await alex("GET", `/hosts/${host}`)
  machine = machines.find(({ name }: { name: string }) => name === "Linux containers").id
  const sandboxes = await swarm.sandboxes("alpine:3.20")
  const network = { network: "proxy" }
  await alex("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes, network, shares: swarm.shares })
  await alex("POST", `/machines/${machine}/set-up`)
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

beforeEach(async () => {
  await laptop.closeAll()
  await rm(dirname(laptop.account), { recursive: true, force: true })
  // A failed test may leave an agent that waits.
  for (const { id, state } of await alex("GET", "/sessions"))
    if (state !== "idle") {
      await alex("POST", `/sessions/${id}/stop`)
      // Its end would make it the latest session.
      await until(id, (now) => now.state === "idle" && !now.stopping)
    }
})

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
  await terminal.shows(/Remote agents .*Linux containers/)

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
  await terminal.shows(/Remote agents .*Linux containers/)
  await terminal.escape()
  await terminal.hides("Remote agents")
  await terminal.shows("local-42")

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

test("a certificate from an unknown authority isn't offered for comparing", async () => {
  const at = (name: string) => join(laptop.home, name)
  const openssl = (...args: string[]) => execFileSync("openssl", args, { stdio: "ignore" })
  const fresh = ["-newkey", "rsa:2048", "-nodes"]
  openssl("req", "-x509", ...fresh, "-subj", "/CN=Authority", "-keyout", at("ca-key"), "-out", at("ca"))
  openssl("req", ...fresh, "-subj", "/CN=localhost", "-keyout", at("its-key"), "-out", at("request"))
  openssl("x509", "-req", "-in", at("request"), "-CA", at("ca"), "-CAkey", at("ca-key"), "-CAcreateserial", "-out", at("its"))
  const requests: string[] = []
  const server = createSecureServer({ key: await readFile(at("its-key")), cert: await readFile(at("its")) }, (request, response) => {
    requests.push(`${request.url}`)
    response.end("{}")
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("Enter the address of the server.")
    await terminal.command(`https://localhost:${(server.address() as AddressInfo).port}`)
    await terminal.shows("or from someone this computer doesn't know.")
    assert.deepEqual(requests, [])
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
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
  const asked: string[] = []
  const silent = createServer((socket) => {
    connections.push(socket.on("error", () => {}))
    socket.once("data", (data) => asked.push(String(data).split(" ")[1]!))
  })
  await new Promise<void>((ready) => silent.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((silent.address() as AddressInfo).port)
    let terminal = await laptop.opencode()
    // While the server still keeps it waiting.
    await worksLocally(terminal)
    // It asks for shared models and whether an agent waits, and nobody hears that it can't.
    const models = "/api/device/shared-models"
    const others = () => asked.filter((path) => path !== models)
    await eventually("it asks the server", () => asked.includes(models) && others().length > 0)
    await sleep(2_000)
    assert.equal(others().length, 1, asked.join(" "))
    // OpenCode loads the plugin more than once, and each waits for its own answer.
    assert.ok(asked.length <= 3, asked.join(" "))
    assert.doesNotMatch(terminal.text(), /swarm|reach/i)
    await terminal.command("/swarm")
    await terminal.shows("Asking the swarm's server")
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
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.shows(/Set up Not set up Linux Can't be used/)
  await terminal.shows(/Windows VMs Windows Offline/)
  assert.doesNotMatch(terminal.text(), /Not for Alex/)
  await terminal.capture("machines")
  await terminal.type("Not set")
  await terminal.enter()
  await terminal.shows("Not set up can't be used")
  await terminal.shows("An administrator hasn't chosen")
  await terminal.capture("machine-unavailable")
  await terminal.enter()
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.type("Windows")
  await terminal.enter()
  await terminal.shows("Windows VMs can't be used")
  await terminal.enter()
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.enter()
  await terminal.shows("No AI connections yet")
  await terminal.shows("You can copy an API key that you saved in OpenCode.")
  await terminal.enter()
  await terminal.shows("No accounts in OpenCode")
  await terminal.enter()

  await work()
  await connectAi(riley, "Riley's own")
  await terminal.command("/swarm-new")
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.enter()
  await terminal.shows("Which AI connection should it use? ")
  await terminal.shows("Work")
  assert.doesNotMatch(terminal.text(), /Riley/)
  await terminal.enter()
  await terminal.shows("You can still type a model's name.")
  await terminal.command("test-model")
  await terminal.shows("New remote session")
  await terminal.shows("Your sessions on this machine share one sandbox.")
  await terminal.shows(`start a session with a new sandbox on ${swarm.url}/sessions/new.`)
  await terminal.type("$ uname; echo from-the-sandbox")
  await terminal.type("\n")
  await terminal.type("This is **Linux** ... and `all` is done")
  await terminal.capture("new-session")
  await terminal.enter()

  // Everything appears as it happens.
  await terminal.shows(/Remote on Linux containers · test-model/)
  await terminal.shows(/The agent wants to run this .*uname; echo from-the-sandbox .*ctrl\+y/, 90_000)
  await terminal.capture("asks")
  await terminal.control("y")
  await terminal.shows("This is the end")
  await decide(terminal, "a")
  await terminal.shows(/Run uname; echo from-the-sandbox You allowed this once Linux from-the-sandbox/)
  await terminal.shows(/This is Linux(?! and)/)
  await terminal.shows("Working…")
  await terminal.capture("session-working")
  swarm.finishReply()
  // Two answers and the title.
  await terminal.shows(/Used so far: 3,300 tokens\. No cost is known/)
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
  await terminal.command("/swarm-pages")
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
  // Commands in the background. Its daemon would only say otherwise once something changes there.
  const { id: remote } = (await alex("GET", "/sessions")).find(({ title }: { title: string }) => title === "Checking the kernel")
  const leaves = (command: string, onPurpose: boolean) =>
    swarm.database(`INSERT INTO session_commands (session_id, id, command, on_purpose)
      VALUES ('${remote}', 'sh_${command.length}', '${command}', ${onPurpose})`)
  assert.doesNotMatch(terminal.text(), /ctrl\+s stop/)
  leaves("npm run dev", true)
  await terminal.shows(/● Ready .*Still runs in the background: npm run dev .*Ask for something else .*ctrl\+s stop/)
  await terminal.capture("left-command")
  leaves("npm test", false)
  await terminal.shows(/● Working .*Waits for a command to end: npm test .*Ask for something else .*ctrl\+s stop/)
  await terminal.capture("awaits-command")
  swarm.database(`DELETE FROM session_commands WHERE session_id = '${remote}'`)
  await terminal.shows(/● Ready/)
  await terminal.hides("Waits for a command to end")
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

test("Alex compares a server's fingerprint once, and no other server gets anything", async () => {
  const cable = await Cable.to(swarm.url)
  const server = cable.url.replace("http:", "https:")
  const { fingerprint } = await alex("GET", "/status")
  const inFours = fingerprint.match(/.{4}/g).join(" ")
  const requests: string[] = []
  const [key, cert] = [join(laptop.home, "other-key"), join(laptop.home, "other-certificate")]
  const made = ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost", "-keyout", key, "-out", cert]
  execFileSync("openssl", made, { stdio: "ignore" })
  const files = { key: await readFile(key), cert: await readFile(cert) }
  const other = createSecureServer(files, (request, response) => {
    requests.push(`${request.url}`)
    response.end("{}")
  })
  await new Promise<void>((ready) => other.listen(0, "127.0.0.1", ready))
  const elsewhere = `https://127.0.0.1:${(other.address() as AddressInfo).port}`
  const connect = async (terminal: Terminal) => {
    await terminal.command("/swarm")
    await terminal.shows("Enter the address of the server.")
    await terminal.command(server)
    await terminal.shows("Is this your server?")
  }
  try {
    let terminal = await laptop.opencode()
    await connect(terminal)
    await terminal.shows(inFours)
    await terminal.capture("fingerprint")
    // Pressing enter without reading isn't an answer.
    await terminal.enter()
    await terminal.hides("Is this your server?")
    assert.doesNotMatch(terminal.text(), /Your code is/)

    swarm.title = "Half of the work"
    const id = await startSession(await work(), "Half ... of it")
    await connect(terminal)
    await terminal.command("yes")
    const [, code] = await terminal.shows(/Your code is ([A-Z]{4}-[A-Z]{4})/)
    await alex("POST", "/device-requests/answer", { code, approve: true })
    await terminal.shows("Remote agents")
    await terminal.escape()
    await terminal.hides("Remote agents")
    assert.equal(JSON.parse(await readFile(laptop.account, "utf8")).fingerprint, fingerprint)
    await openSession(terminal, "Half of the work")
    // The prompt has that word too.
    await terminal.shows(/Half \.\.\. of it Half/)
    assert.doesNotMatch(terminal.line(), /Half of it/)
    swarm.finishReply()
    await terminal.shows("Half of it")

    // Someone else has the address now.
    cable.leadTo(elsewhere)
    await terminal.command("Send this only to my server")
    await terminal.shows("The connection to the server was lost")
    await terminal.close()
    terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("because its certificate has another key.")
    await terminal.capture("other-server")
    await terminal.escape()
    await worksLocally(terminal)
    assert.deepEqual(requests, [])

    // Back in the own network, without comparing again.
    cable.leadTo(swarm.url)
    await terminal.command("/swarm")
    await terminal.shows("Half of the work")
    await terminal.close()
    await alex("DELETE", `/sessions/${id}`)
  } finally {
    swarm.title = usualTitle
    other.closeAllConnections()
    other.close()
    await cable.stop()
  }
})

/** Decides about what the screen shows, once someone could have read it. */
async function decide(terminal: Terminal, key: "a" | "s" | "r") {
  await terminal.shows("Allow once")
  await sleep(600)
  await terminal.type(key)
}

/** What a session is right now. */
const look = (session: string) => alex("GET", `/sessions/${session}`)

/** Starts a session in the browser. */
async function startSession(aiConnectionId: string, ...lines: string[]) {
  const text = lines.join("\n")
  const { id } = await alex("POST", "/sessions", { machineId: machine, aiConnectionId, model: "test-model", text })
  return id as string
}

/** Decides in a session of OpenCode, where a question opens by itself. */
async function decideHere(terminal: Terminal, answer: "once" | "session") {
  await terminal.shows("Allow once")
  await terminal.answer(...(answer === "session" ? ["\x1b[B", "\r"] : ["\r"]))
}

/** Opens the newest session on the swarm's own page. */
async function openPage(terminal: Terminal, title: string | RegExp) {
  await terminal.command("/swarm-pages")
  await terminal.shows("Remote sessions")
  await terminal.shows(title)
  await terminal.enter()
}

test("a question is noticed during local work, and leads to the agent's own session", async () => {
  const connection = await work()
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.escape()
  await worksLocally(terminal)
  await terminal.type("half a thou")
  await terminal.leave()

  const session = await startSession(connection, "$ mkdir -p x && touch x/one", "$ rm -rf x", "@ $ uname # by-a-subagent", "All done")
  await terminal.shows(/A remote agent needs your answer: .* on Linux containers ctrl\+y to see it/, 90_000)
  await terminal.capture("notice")
  // These keys belong to what Alex types, and nothing takes them away.
  await terminal.type("ght asr")
  await terminal.shows("half a thought asr")
  // Longer than it takes to ask again.
  await sleep(8_500)
  await terminal.shows("half a thought asr")
  const { answered, state } = await look(session)
  assert.deepEqual([answered, state], [[], "asking"])
  // Once, however often the plugin asks.
  assert.equal(terminal.notifications().length, 1)
  assert.match(terminal.notifications()[0]!, /needs your answer$/)

  await terminal.control("y")
  await terminal.shows(/Linux Containers · test-model/i)
  await terminal.shows(/The agent wants to run this\. .*mkdir -p x && touch x\/one .*Allow once/)
  await terminal.capture("notice-opened")
  // The question is on the screen, so nothing else says it.
  await terminal.hides("needs your answer")
  await decideHere(terminal, "once")
  await terminal.shows(/The agent wants to run this\. .*rm -rf x/)
  await decideHere(terminal, "once")
  await terminal.shows(/A subagent wants to run this\. .*uname # by-a-subagent/)
  await allow(session)
  await terminal.shows("All done")
  await terminal.hides("Allow once")

  // Answered in the browser before Alex looked.
  await terminal.command("/new")
  await terminal.shows("Build · Test Nobody")
  const other = await startSession(connection, "$ touch other", "Done")
  await terminal.shows("A remote agent needs your answer", 90_000)
  await allow(other)
  await terminal.hides("needs your answer")

  // A click does the same as the key.
  await startSession(connection, "$ echo clicked", "Done")
  await terminal.shows("A remote agent needs your answer", 90_000)
  const notice = terminal.find("A remote agent needs")
  // Letting go over the notice after selecting text elsewhere doesn't open it.
  await terminal.mouse("press", { x: notice.x, y: notice.y - 5 })
  await terminal.mouse("drag", notice)
  await terminal.mouse("release", notice)
  await sleep(500)
  await terminal.shows("A remote agent needs your answer")
  await terminal.mouse("press", notice)
  await terminal.mouse("release", notice)
  await terminal.shows(/echo clicked .*Allow once/)
  await decideHere(terminal, "once")
  await terminal.shows("Done")
  await terminal.close()
})

test("Alex reads everything that a remote agent changed", async () => {
  const connection = await work()
  const files = [
    "seq 1 30000 > numbers.txt",
    "head -c 90000 /dev/zero | tr '\\0' x > one-line.txt; echo END >> one-line.txt",
    "printf 'a\\033[2Jb\\n' > \"$(printf 'two\\nlines.txt')\"",
    "head -c 700000 /dev/zero > large.bin; touch empty.txt",
    "echo '*.log' > .gitignore; touch a.log b.log",
  ]
  swarm.title = "Many changes"
  const session = await startSession(connection, `$ ${files.join("; ")}`, "All written")
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await until(session, ({ state, title }) => state === "asking" && title === "Many changes")
  swarm.title = usualTitle
  await openSession(terminal, "Many changes")
  await terminal.shows("Allow once")
  await terminal.answer("\r")
  await terminal.shows("All written")

  await terminal.command("/diff")
  await terminal.shows("Compared with the files when this session started.")
  await terminal.shows(/New \+30000 numbers\.txt/, 60_000)
  await terminal.shows("New +1 two⟨U+000A⟩lines.txt")
  await terminal.shows("2 files not shown, because a .gitignore file leaves them out.")
  await terminal.capture("changes")
  for (const [name, what] of [
    [".gitignore", "+*.log"],
    ["empty.txt", "This file is empty."],
    ["large.bin", "This file is too large to show here, or can't be read."],
    ["numbers.txt", /\+1 .*\+2 .*\+3/],
  ] as const) {
    await terminal.enter()
    await terminal.shows(name)
    await terminal.shows(what)
    await terminal.escape()
    await terminal.shows("enter read")
    await terminal.type("\x1b[B")
  }
  await terminal.type("\x1b[A")
  await terminal.enter()
  await terminal.shows("Lines 1 to 500 of 30,000")
  await terminal.capture("changes-file")
  for (let page = 0; !/Lines 501 to 1,000/.test(terminal.text()); page += 1) {
    assert.ok(page < 50, terminal.text())
    await terminal.pageDown()
  }
  // Nothing is left out in between.
  await terminal.shows(/\+501 .*\+502 /)
  await terminal.type("\x1b[A")
  await terminal.shows(/\+499 .*\+500 .*Scroll on to see the next lines Lines 1 to 500/)
  await terminal.end()
  await terminal.shows(/\+29999 .*\+30000 .*This is the end/, 2_000)
  await terminal.type("n")
  await terminal.shows("one-line.txt")
  await terminal.end()
  await terminal.shows(/xxxEND .*This is the end/, 2_000)
  await terminal.type("n")
  await terminal.shows("+a⟨U+001B⟩[2Jb")
  await terminal.escape()
  await terminal.escape()
  await terminal.shows("All written")
  await terminal.close()
})

/** Has accounts saved in OpenCode, all with "planted" in their secrets. Can't reach any real service. */
async function laptopWithAccounts() {
  const own = await Computer.start({ HTTPS_PROXY: "http://127.0.0.1:9", NO_PROXY: "localhost,127.0.0.1" })
  const config = join(own.home, ".config/opencode/opencode.json")
  const settings = JSON.parse(await readFile(config, "utf8"))
  settings.providers.openrouter = { settings: { baseURL: "http://127.0.0.1:9/proxy" } }
  await writeFile(config, JSON.stringify(settings))
  const key = (key: string) => ({ type: "key", key })
  const signIn = { type: "oauth", methodID: "chatgpt-browser", access: "planted-a", refresh: "planted-r", expires: Date.now() + 1e10 }
  await own.saveAccounts([
    { id: "cred_plan", integrationID: "anthropic", label: "Pasted", active: false, value: key("sk-ant-oat01-planted") },
    { id: "cred_work", integrationID: "anthropic", label: "Work key", active: true, value: key("sk-ant-api03-planted") },
    { id: "cred_chat", integrationID: "openai", label: "ChatGPT", active: true, value: signIn },
    { id: "cred_away", integrationID: "openrouter", label: "Company", active: true, value: key("sk-or-v1-planted") },
    { id: "cred_else", integrationID: "nobody", label: "Elsewhere", active: true, value: key("sk-planted-else") },
  ])
  // The first time in a folder, OpenCode shows its screen a moment before it has our commands.
  const terminal = await own.opencode()
  await terminal.type("/swarm-share")
  await terminal.shows("Let them use tools on this computer")
  await terminal.close()
  return own
}

/** Goes from the command to the last question. */
async function pickKey(terminal: Terminal, label: string, name = "") {
  await terminal.command("/swarm-add-account")
  await chooseKey(terminal, label, name)
}

async function chooseKey(terminal: Terminal, label: string, name = "") {
  await terminal.shows("Which API key should be copied?")
  await terminal.type(label)
  await terminal.enter()
  await terminal.shows("What should it be called?")
  if (name) await terminal.type(`\x15${name}`)
  await terminal.enter()
  await terminal.shows("Copy this key to the swarm?")
}

test("Alex copies an API key from OpenCode and works with it right away", async () => {
  const own = await laptopWithAccounts()
  try {
    const before = own.run("auth", "export")
    const terminal = await own.opencode()
    await signIn(terminal)
    await terminal.escape()
    await pickKey(terminal, "Work key", "Copied")
    await terminal.shows(`Your API key Work key for Anthropic goes to ${swarm.url} It becomes the AI connection Copied`)
    await terminal.shows("until you disconnect it on the web page.")
    await terminal.capture("copy-key")
    await terminal.command("yes")
    await terminal.shows("Copied was added")
    await terminal.escape()

    // The same key again, under another name.
    await pickKey(terminal, "Work key", "Twice")
    await terminal.command("yes")
    await terminal.shows("Twice wasn't added")
    await terminal.shows("You already added this key. Its connection is called Copied.")
    await terminal.enter()

    // Once it is disconnected, the key can come back.
    const [{ id: gone }] = (await alex("GET", "/ai-connections")).filter(({ name }: { name: string }) => name === "Copied")
    await alex("DELETE", `/ai-connections/${gone}`)
    await pickKey(terminal, "Work key", "Copied")
    await terminal.command("yes")
    await terminal.shows("Copied was added")
    await terminal.shows("Start a remote session with it?")

    const find = async () => (await alex("GET", "/ai-connections")).find(({ name }: { name: string }) => name === "Copied")
    const { id, provider, device } = await find()
    const [{ device: known }] = await devices()
    assert.deepEqual([provider, device], ["anthropic", known])

    // Agents can use it. From before the first one does, it leads to the stand-in for the service.
    swarm.database(`UPDATE ai_connections SET provider = 'compatible', address = 'http://model.test/v1' WHERE id = '${id}'`)
    await terminal.enter()
    await terminal.shows(/Linux containers Linux, Through the proxy Online/)
    await terminal.enter()
    await terminal.shows("Which AI connection should it use? ")
    // It is chosen already.
    await terminal.enter()
    await terminal.shows("Model for Copied")
    await terminal.shows("You can still type a model's name.")
    await terminal.command("test-model")
    await terminal.shows(/New session on Linux containers .*The agent starts with an empty folder/)
    await terminal.enter()
    await terminal.shows(/Linux Containers · test-model \(Copied\)/i)
    await terminal.command("With my own key")
    await terminal.shows(/With my own key .*With my own key/, 90_000)

    // After the same command in a session, what Alex types goes to the agent.
    await terminal.control("p")
    await terminal.command("Copy an API key")
    await chooseKey(terminal, "Work key", "Never")
    await terminal.escape()
    await terminal.hides("Copy this key to the swarm?")
    await terminal.command("Still here")
    await terminal.shows(/Still here .*Still here/, 60_000)
    // And back in local work, it goes to OpenCode's own prompt.
    await terminal.command("/new")
    await terminal.shows("Build · Test Nobody")
    await pickKey(terminal, "Work key", "Never")
    await terminal.escape()
    await terminal.hides("Copy this key to the swarm?")
    await worksLocally(terminal)

    assert.doesNotMatch(terminal.raw, /planted/)
    await terminal.close()
    assert.equal(own.run("auth", "export"), before)
    // OpenCode's own database is the only place that has it.
    const found = execFileSync("grep", ["-rlaE", "planted", own.home], { encoding: "utf8" }).trim().split("\n")
    assert.ok(found.every((file) => /\/opencode\.db(-\w+)?$/.test(file)), found.join())
    await alex("DELETE", `/ai-connections/${id}`)
  } finally {
    await own.stop()
  }
})

test("no key leaves OpenCode without a clear yes, and each only once", async () => {
  type Sent = { id: string; name: string; provider: string; key: string }
  const sent: Sent[] = []
  let requests = ""
  let version = VERSION
  let then: "keep" | "lose" | "refuse" = "keep"
  const somewhere = { id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: MINE }
  let all: object[] = [somewhere]
  const kept: { id: string; name: string; chosenId?: string }[] = [{ id: "a", name: "Work" }]
  const server = createWebServer(async (request, response) => {
    let body = ""
    for await (const part of request) body += part
    requests += `${request.method} ${request.url} ${body}\n`
    response.setHeader("swarm-device-version", version)
    if (request.method === "GET") {
      const path = request.url!.replace("/api/device", "").replace("?withSignIns=true", "")
      return response.end(JSON.stringify(path === "/ai-connections" ? kept : path === "/machines" ? all : []))
    }
    const one: Sent = JSON.parse(body)
    sent.push(one)
    if (then === "refuse") return response.writeHead(422).end(JSON.stringify({ error: "Not this one." }))
    if (then === "keep") kept.push({ id: "kept", name: one.name, chosenId: one.id })
    // Either way, the plugin gets no answer.
    response.destroy()
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const own = await laptopWithAccounts()
  const shared = laptop
  try {
    laptop = own
    await signedInTo((server.address() as AddressInfo).port)
    const terminal = await own.opencode()
    await terminal.command("/swarm-add-account")
    // What is behind the dialog shows between its lines.
    await terminal.shows(/API keys .*Anthropic, (Pasted|Work key) .*Anthropic, (Pasted|Work key)/)
    await terminal.shows(/Sign-ins only work in OpenCode .*OpenAI, ChatGPT/)
    await terminal.shows(/Add these on the web page .*Nobody, Elsewhere/)
    await terminal.capture("accounts")
    for (const [label, reason] of [
      ["ChatGPT", "This is a sign-in and not an API key."],
      ["Company", "OpenCode uses this service at another address"],
      ["Elsewhere", "OpenCode can't say for certain"],
    ]) {
      await terminal.type(label!)
      await terminal.enter()
      await terminal.shows(`${label} can't be copied`)
      await terminal.shows(reason!)
      await terminal.enter()
      await terminal.shows("Which API key should be copied?")
    }
    await terminal.escape()

    // A name that is taken is noticed before anything is sent.
    await terminal.command("/swarm-add-account")
    await terminal.shows("Which API key should be copied?")
    await terminal.type("Work key")
    await terminal.enter()
    await terminal.shows("What should it be called?")
    await terminal.command("\x15work")
    await terminal.shows("You already have a connection called work.")
    await terminal.escape()

    // Neither Enter nor anything else but yes is a confirmation.
    for (const answer of ["", "no", "y"]) {
      await pickKey(terminal, "Work key")
      await terminal.command(answer)
      await terminal.hides("Copy this key to the swarm?")
    }
    await pickKey(terminal, "Work key")
    await terminal.escape()
    // A plan's token isn't sent even then.
    await pickKey(terminal, "Pasted")
    await terminal.command("yes")
    await terminal.shows("Pasted wasn't added")
    await terminal.shows("This doesn't look like an API key of Anthropic")
    await terminal.shows("You can also enter a key at http")
    await terminal.capture("key-refused")
    await terminal.enter()
    // Nor anything to a server that doesn't know what to do with it.
    version = 3
    await terminal.command("/swarm-add-account")
    await terminal.shows("is too old for the swarm's plugin in this OpenCode.")
    await terminal.enter()
    version = VERSION
    assert.deepEqual(sent, [])
    assert.doesNotMatch(requests, /planted|Work key|Pasted|ChatGPT|Company|Elsewhere|POST/)

    // It arrives, and only the answer is lost.
    await pickKey(terminal, "Work key", "First")
    await terminal.command("yes")
    await terminal.shows("First was added")
    // From then on, it goes by the ID that the server gave it.
    await terminal.enter()
    await terminal.shows(/Somewhere Linux/)
    await terminal.enter()
    await terminal.shows("Which AI connection should it use?")
    await terminal.enter()
    await terminal.shows("Model for First")
    await terminal.escape()
    assert.match(requests, /GET \/api\/device\/ai-connections\/kept\/models/)
    const [{ id, ...first }] = sent as unknown as [Sent]
    assert.deepEqual(first, { name: "First", provider: "anthropic", key: "sk-ant-api03-planted" })
    assert.deepEqual([sent.length, kept.at(-1)], [1, { id: "kept", name: "First", chosenId: id }])
    // It never arrives, and nothing sends it again.
    then = "lose"
    await pickKey(terminal, "Work key", "Second")
    await terminal.command("yes")
    await terminal.shows("Second wasn't added")
    await terminal.shows("The connection was lost before the key arrived")
    await terminal.enter()
    then = "refuse"
    await pickKey(terminal, "Work key", "Third")
    await terminal.command("yes")
    await terminal.shows("Third wasn't added")
    await terminal.shows("Not this one.")
    await terminal.enter()
    assert.deepEqual(sent.map(({ name }) => name), ["First", "Second", "Third"])
    assert.doesNotMatch(requests, /planted-|oat01|else/)

    // Whoever has to set up a machine first chooses it on the web page.
    all = [{ ...somewhere, personal: [] }, { ...somewhere, id: "other", name: "Another", personal: [] }]
    then = "keep"
    for (const [name, page] of [["Fourth", ""], ["Fifth", "set-up"]] as const) {
      await pickKey(terminal, "Work key", name)
      await terminal.command("yes")
      await terminal.shows(`${name} was added`)
      await terminal.enter()
      await terminal.shows("Set up a machine first")
      await terminal.enter()
      await terminal.hides("Set up a machine first")
      assert.deepEqual(await own.opens(), [`http://127.0.0.1:${(server.address() as AddressInfo).port}/${page}`])
      all = all.map((one) => ({ ...one, setUpPage: true }))
    }
    assert.doesNotMatch(terminal.raw, /planted/)
    await terminal.close()
  } finally {
    laptop = shared
    server.closeAllConnections()
    server.close()
    await own.stop()
  }
})

test("Alex uses their own Claude plan", async () => {
  await connectAi(alex, "Instead")
  const person = (await alex("GET", "/people")).find((one: { username: string }) => one.username === "alex")
  const { id: plan } = await alex("POST", "/claude-plans", { machineId: machine, name: "Your Claude plan" })
  await swarm.claude(person.id, plan, "login")
  await eventually("Alex is signed in to Claude", async () => (await alex("GET", "/claude-plans"))[0].signedIn)

  const terminal = await laptop.opencode()
  await signIn(terminal)
  // The service of the other one doesn't list its models, so /models only knows what Alex typed before.
  await startHere(terminal, "Instead", "other-model")
  await terminal.command("/new")
  await terminal.shows("Build · Test Nobody")

  await terminal.command("/swarm")
  await terminal.shows(/Linux containers Linux, Through the proxy/)
  await terminal.command("Linux containers")
  await terminal.shows("Which AI connection should it use?")
  await terminal.command("Your Claude plan")
  await terminal.shows("Model for Your Claude plan")
  await terminal.shows("Sonnet")
  await terminal.capture("claude-plan-models")
  await terminal.command("Opus")
  await terminal.shows("New session on Linux containers")
  await terminal.enter()
  await terminal.shows(/Linux Containers · .*Your Claude plan/i)
  await terminal.command("Hello penguins")
  await terminal.shows("Claude opus heard: Hello penguins", 90_000)

  // It says what is wrong. Alex can wait, or choose something else.
  await terminal.command("claude: LIMIT 3600")
  await terminal.shows("Your Claude plan has reached its limit until")
  await terminal.capture("claude-plan-limit")
  await terminal.command("Hello seals")
  await terminal.shows("Claude opus heard: Hello seals")
  await terminal.command("claude: REFUSE")
  await terminal.shows("Your Claude login on this machine has ended")
  await terminal.shows(`Sign in again at ${swarm.url}/ai`)
  await terminal.capture("claude-plan-ended")
  // A new session leads to the page of that plan.
  await terminal.command("/swarm")
  await terminal.shows("Remote agents")
  await terminal.command("Linux containers")
  await terminal.shows(/Your Claude plan Sign in first/)
  await terminal.capture("claude-plan-sign-in")
  await terminal.type("Your Claude plan")
  await terminal.enter()
  await terminal.shows("Your Claude plan needs you to sign in, on this page:")
  await terminal.shows("Then run /swarm again.")
  await terminal.enter()
  await terminal.hides("Then run /swarm again.")
  assert.deepEqual(await laptop.opens(), [`${swarm.url}/ai/claude/${plan}`])
  // The same session goes on with something else.
  await goOnWith(terminal, "other-model (Instead)", "Going on")
  await terminal.shows(/Now with other-model \(Instead\)\. .*Going on/)
  await terminal.close()
})

test("Riley has only a Claude plan, and goes on with a key from OpenCode when that ends", async () => {
  for (const { id } of await riley("GET", "/ai-connections")) await riley("DELETE", `/ai-connections/${id}`)
  const [person] = (await alex("GET", "/people")).filter((one: { username: string }) => one.username === "riley")
  await riley("POST", `/machines/${machine}/set-up`)
  const { id: plan } = await riley("POST", "/claude-plans", { machineId: machine, name: "Your Claude plan" })
  await swarm.claude(person.id, plan, "login")
  await eventually("Riley is signed in to Claude", async () => (await riley("GET", "/claude-plans"))[0].signedIn)
  // Before it is saved, so that the made-up key never goes to the real service.
  swarm.database(`CREATE FUNCTION to_stand_in() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
    NEW.provider := 'compatible'; NEW.address := 'http://model.test/v1'; RETURN NEW; END $$`)
  swarm.database(`CREATE TRIGGER to_stand_in BEFORE INSERT ON ai_connections
    FOR EACH ROW WHEN (NEW.device IS NOT NULL) EXECUTE FUNCTION to_stand_in()`)
  const own = await laptopWithAccounts()
  try {
    const terminal = await own.opencode()
    await riley("POST", "/device-requests/answer", { code: await askForCode(terminal), approve: true })
    await terminal.shows("Remote agents")
    await terminal.escape()
    await terminal.hides("Remote agents")
    swarm.title = "Before it ended"
    await startHere(terminal, "Your Claude plan", "Opus", true)
    await terminal.command("Hello penguins")
    await terminal.shows("Claude opus heard: Hello penguins", 90_000)
    await terminal.command("claude: REFUSE")
    await terminal.shows("Your Claude login on this machine has ended", 90_000)
    const [{ id }] = await riley("GET", "/sessions")
    await terminal.shows(/Choose one with \/models, or add an account with \/swarm-add-account\./)
    await terminal.capture("no-other-connection")
    await pickKey(terminal, "Work key", "Copied here")
    await terminal.command("yes")
    await terminal.shows("Copied here was added")
    // The stand-in for the service doesn't list its models, so Riley has to type one in a new session first.
    await terminal.enter()
    await terminal.shows(/Linux containers Linux, Through the proxy/)
    await terminal.enter()
    await terminal.shows("Which AI connection should it use?")
    await terminal.enter()
    await terminal.shows("Model for Copied here")
    await terminal.command("other-model")
    await terminal.shows("New session on Linux containers")
    await terminal.enter()
    await terminal.shows(/Linux Containers · other-model/i)
    const { title } = await riley("GET", `/sessions/${id}`)
    await openSession(terminal, title)
    await terminal.shows("Claude opus heard: Hello penguins")
    await goOnWith(terminal, "other-model (Copied here)", "Going on")
    // The stand-in repeats what it was told.
    await terminal.shows(/Now with other-model \(Copied here\)\. .*Going on/)

    const session = await riley("GET", `/sessions/${id}`)
    const [copied] = (await riley("GET", "/ai-connections")).filter((one: { name: string }) => one.name === "Copied here")
    assert.deepEqual([session.aiConnectionId, session.model], [copied.id, "other-model"])
    assert.doesNotMatch(terminal.raw, /planted/)
    await terminal.close()
  } finally {
    swarm.title = usualTitle
    swarm.database("DROP FUNCTION to_stand_in CASCADE")
    await own.stop()
  }
})

test("Alex signs in to their own ChatGPT accounts", async () => {
  const accounts = () => alex("GET", "/chatgpt-plans") as Promise<{ id: string; name: string; signedIn: boolean }[]>
  const agree = async (address: string, sub: string) =>
    (await swarm.atOpenAi("sign-in", { address, account: { sub, email: `${sub}@example.com` } })).address as string
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.escape()
  const add = async (name: string) => {
    await terminal.shows("Where should agents use this account?")
    await terminal.command("Linux containers")
    // Everyone reads this first.
    await terminal.shows(/“a remote runtime only that user controls”.*whoever has root there.*“Creating multiple accounts/)
    await terminal.shows("https://openai.com/policies/sign-in-with-chatgpt-terms")
    await terminal.shows(`Your data here: ${swarm.url}/privacy/chatgpt`)
    await terminal.capture("chatgpt-rules")
    await terminal.enter()
    await terminal.shows("What should this account be called?")
    await terminal.command(name)
  }

  // The usual way: the browser comes back to this computer, and nobody has to copy anything.
  await laptop.opened()
  await terminal.command("/swarm-chatgpt")
  await add("")
  const [link] = await laptop.opens()
  await terminal.shows("Sign in on the page that opened in your browser")
  await terminal.capture("chatgpt-waiting")
  const back = await fetch(await agree(link!, "alex-private"))
  assert.equal(back.status, 200)
  assert.match(await back.text(), /Go back to OpenCode/)
  await terminal.shows("You signed in as a…@example.com. Agents can use ChatGPT now.", 60_000)
  await terminal.capture("chatgpt-signed-in")
  await terminal.enter()
  await terminal.hides("You signed in as")

  // Someone who changes their mind leaves nothing behind.
  await terminal.command("/swarm-chatgpt")
  // Both are on the same host.
  await terminal.shows(/ChatGPT Linux containers, Not set up Signed in/)
  await terminal.capture("chatgpt-accounts")
  await terminal.command("Sign in to another")
  await add("chatgpt")
  await terminal.shows("already")
  // The dialog has the name in it, and they add to that.
  await terminal.command(" at work")
  await laptop.opens()
  await terminal.shows("Sign in on the page that opened")
  await terminal.escape()
  await eventually("the other account is gone", async () => (await accounts()).length <= 1)

  // Without a browser here, such as over SSH, they use another device and copy the address.
  const noBrowser = join(laptop.home, "no-browser")
  await writeFile(noBrowser, "")
  try {
    await terminal.command("/swarm-chatgpt")
    await terminal.shows("Your ChatGPT accounts")
    await terminal.command("Sign in to another")
    // Not a name that Alex already has from the tests above.
    await add("Office")
    const [, shown] = await terminal.shows(/on any device, and sign in there(?:\. It is in your clipboard too)?: (https:.*) If your browser says/, 60_000)
    await terminal.capture("chatgpt-link")
    await terminal.command("http://127.0.0.1:1234/auth/callback?code=1&state=other")
    await terminal.shows("That isn't the address of the page that opened")
    const address = await agree(shown!.replaceAll(" ", ""), "alex-work")
    await terminal.command(address.replace("http://", ""))
    await terminal.shows("Agents can use Office now.", 60_000)
    await terminal.enter()
  } finally {
    await rm(noBrowser)
  }

  // Alex chooses which account a session uses.
  await eventually("all accounts are signed in", async () => (await accounts()).every(({ signedIn }) => signedIn))
  await terminal.command("/swarm")
  await terminal.shows(/Linux containers Linux, Through the proxy/)
  await terminal.command("Linux containers")
  await terminal.shows(/Which AI connection should it use\?.*ChatGPT.*Office/)
  await terminal.command("Office")
  await terminal.shows("GPT-6.2 Sol")
  // Alex may have another connection with this name.
  await terminal.command("6.2 Sol")
  await terminal.shows("New session on Linux containers")
  await terminal.enter()
  await terminal.shows(/Linux Containers · .*Office/i)
  await terminal.command("Hello penguins")
  await terminal.shows("alex-work heard: Hello penguins", 90_000)

  // At a limit, the session waits. Nothing offers another account.
  await swarm.atOpenAi("limit", { sub: "alex-work", how: "now" })
  await terminal.command("Hello seals")
  await terminal.shows(/Your ChatGPT account "Office" has reached a limit of its plan\. .*Send your prompt again later/, 60_000)
  await terminal.capture("chatgpt-limit")
  assert.doesNotMatch(terminal.line(), /\/models|\/swarm-add-account/)
  await swarm.atOpenAi("limit", { sub: "alex-work" })
  await terminal.command("Hello whales")
  await terminal.shows("alex-work heard: Hello whales", 60_000)
  await terminal.close()
  for (const { id } of await accounts()) await alex("DELETE", `/chatgpt-plans/${id}`)
  await eventually("all accounts are gone", async () => !(await accounts()).length)
})

test("a server can't send people to another page than OpenAI's", async () => {
  const plan = { id: "p", name: "Work", machines: [{ id: "m", name: "Somewhere" }], signedIn: false, signingOut: false, canSignIn: true, limited: false, problem: null }
  const asked: string[] = []
  let isOld = true
  const server = standIn((request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (isOld) return void response.setHeader("swarm-device-version", 5).writeHead(path === "/chatgpt-plans" ? 404 : 200).end("[]")
    if (request.method !== "GET") asked.push(`${request.method} ${path}`)
    if (path === "/chatgpt-plans") return void response.end(JSON.stringify([plan]))
    if (path.endsWith("/link")) return void response.end(JSON.stringify({ address: "https://auth.openai.com.evil.example/api/accounts/authorize?state=1" }))
    if (path.endsWith("/start")) return void response.writeHead(204).end()
    response.end("[]")
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((server.address() as AddressInfo).port)
    await laptop.opened()
    const terminal = await laptop.opencode()
    await terminal.command("/swarm-chatgpt")
    await terminal.shows("is too old for the swarm's plugin")
    await terminal.enter()
    isOld = false
    await terminal.command("/swarm-chatgpt")
    await terminal.shows("Work Somewhere Not signed in")
    await terminal.enter()
    await terminal.shows("Before you sign in")
    await terminal.enter()
    await terminal.shows("This link isn't safe")
    await terminal.shows("this was wrong in it: address.")
    assert.doesNotMatch(terminal.line(), /evil/)
    assert.deepEqual(await laptop.opened(), [])
    assert.deepEqual(asked, ["POST /chatgpt-plans/p/start", "POST /chatgpt-plans/p/link"])
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

/** Does something while the connection to the server is broken in some way. */
async function through(run: (cable: Cable) => Promise<void>) {
  const cable = await Cable.to(swarm.url)
  try {
    await run(cable)
  } finally {
    await cable.stop()
  }
}

/** A path on the screen, which breaks long ones anywhere. */
const broken = (path: string) =>
  new RegExp([...path].map((letter) => letter.replace(/[.\\]/, "\\$&")).join(" ?"))

const PIXEL =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="

test("Alex gives an agent files by dropping them or by their path", () => through(async (cable) => {
  const at = (name: string) => join(laptop.home, "project", name)
  await writeFile(at("shot one.png"), Buffer.from(PIXEL, "base64"))
  await writeFile(at("notes.txt"), "from-the-laptop")
  await writeFile(at("a.log"), "a log")
  await writeFile(at(".env"), "KEY=secret")
  await work()
  const terminal = await laptop.opencode()
  await signIn(terminal, cable.url)
  await terminal.escape()
  await terminal.command("/swarm-new")
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.enter()
  await terminal.shows("Which AI connection should it use?")
  await terminal.command("Work")
  await terminal.shows("You can still type a model's name.")
  // Instead of the last one, if there was any.
  await terminal.control("u")
  await terminal.command("test-model")
  await terminal.shows("New remote session")

  // The path becomes a file, and one key makes it text again.
  await terminal.type("$ cat .swarm-files/*/notes.txt")
  const dropped = at("shot one.png").replace(" ", "\\ ")
  await terminal.paste(`${dropped} `)
  await terminal.shows(/shot one\.png \d+ bytes The path that you pasted became a file\. Press ctrl\+t to turn it back into text\./)
  assert.doesNotMatch(terminal.line(), /shot\\/)
  await terminal.capture("files-pasted")
  await terminal.control("t")
  await terminal.hides("This file goes with your prompt")
  await terminal.shows(broken("project/shot\\ one.png"))
  await terminal.type("\x7f".repeat(dropped.length + 1))
  await terminal.shows(/cat \.swarm-files\/\*\/notes\.txt enter start/)
  await terminal.paste(`'${at("shot one.png")}'\n'${at("notes.txt")}'`)
  await terminal.shows("The paths that you pasted became files. Press ctrl+t to turn them back into text.")

  // Anything else stays text.
  await terminal.type("\n")
  await terminal.paste(`I read ${at("a.log")}`)
  await terminal.shows(broken("project/a.log"))
  assert.equal(terminal.count(" bytes"), 2)

  // Enter was meant for the prompt, so it doesn't give away a secret.
  await terminal.type("\n")
  await terminal.paste(at(".env"))
  await terminal.shows("Does this file hold secrets?")
  await terminal.capture("files-secret")
  await terminal.enter()
  await terminal.hides("Does this file hold secrets?")
  await terminal.shows(broken("project/.env"))
  assert.equal(terminal.count(" bytes"), 2)

  // Looking for a file takes no keys away from a dialog that opened meanwhile.
  await terminal.type("\n")
  await terminal.type(`\x1b[200~${at("missing")}\x1b[201~\x0c`)
  await terminal.shows("Which file should go with your prompt?")
  await terminal.command(join(laptop.home, "project"))
  await terminal.shows("There is no file with that path. Folders can't be added.")
  await terminal.type("/a.log")
  await terminal.enter()
  await terminal.shows(/\+ a\.log 5 bytes Press ctrl\+t to remove the last one\./)
  await terminal.capture("files-added")

  // The connection is lost while they are sent. What was stopped can be sent again.
  cable.silence()
  await terminal.enter()
  await terminal.shows("Sending the files. Press ctrl+t to stop.")
  await terminal.control("t")
  await terminal.shows("You stopped this before it was sent. Press enter to send it.")
  assert.equal(terminal.count(" bytes"), 3)
  cable.change()
  await terminal.enter()
  await terminal.shows(/shot one\.png \d+ bytes · Shown to the AI notes\.txt 15 bytes a\.log 5 bytes/, 90_000)
  assert.doesNotMatch(terminal.line(), /with your prompt/)
  await terminal.shows("The agent wants to run this", 90_000)
  await terminal.capture("files-sent")
  await terminal.control("y")
  await decide(terminal, "a")
  await terminal.shows("from-the-laptop")
  await terminal.shows(/● Ready/)

  // They also go with a later prompt, and stay with it until it is sent.
  await terminal.paste(at("notes.txt"))
  await terminal.shows("became a file")
  await terminal.enter()
  await terminal.shows("Also write what the agent should do with the files.")
  await terminal.escape()
  await terminal.command("/swarm-pages")
  await terminal.shows("Remote sessions")
  await terminal.enter()
  await terminal.shows("became a file")

  // A terminal pastes nothing if the clipboard only has a picture. Without one, that says nothing.
  await terminal.paste("")
  await terminal.type("Once more")
  assert.doesNotMatch(terminal.line(), /clipboard/)
  await terminal.control("v")
  await terminal.shows("There is no picture in the clipboard, or OpenCode can't get it.")
  await writeFile(join(laptop.home, "clipboard"), "")
  await terminal.control("v")
  await terminal.shows(/There is no picture in the clipboard\./)
  await writeFile(join(laptop.home, "clipboard"), Buffer.alloc(20 * 1024 ** 2))
  await terminal.control("v")
  await terminal.shows("up to 20 MB together")
  await writeFile(join(laptop.home, "clipboard"), Buffer.from(PIXEL, "base64"))
  await terminal.paste("")
  await terminal.shows(/\+ clipboard\.png 70 bytes Press ctrl\+t to remove the last one\./)
  assert.doesNotMatch(terminal.line(), /up to 20 MB/)
  // Also as a command, after which typing goes on.
  await terminal.type("\x10")
  await terminal.shows("Search commands")
  await terminal.command("Add the picture from")
  await terminal.shows(/clipboard\.png 70 bytes \+ clipboard\.png 70 bytes/)
  await terminal.type(" again")
  await terminal.shows("Once more again")
  await terminal.capture("files-clipboard")
  await terminal.control("t")
  await terminal.shows(/70 bytes Press ctrl/)
  await terminal.enter()
  await terminal.shows(/Once more again notes\.txt 15 bytes clipboard\.png 70 bytes/)
  await terminal.hides("goes with your prompt")
  await terminal.hides("go with your prompt")
}))

test("files go on by themselves after the connection was lost, and their prompt arrives once", () => through(async (cable) => {
  await startSession(await work(), "Ready")
  await writeFile(join(laptop.home, "project", "notes.txt"), "from-the-laptop")
  const terminal = await laptop.opencode()
  await signInOnPage(terminal, cable.url)
  await terminal.enter()
  await terminal.shows(/● Ready/, 90_000)
  await terminal.paste(join(laptop.home, "project", "notes.txt"))
  await terminal.shows("became a file")
  await terminal.type("Read this")

  await cable.unplug()
  const sending = "Sending the files. Press ctrl+t to stop."
  await terminal.enter()
  await terminal.shows(sending)
  await sleep(3_000)
  await terminal.shows(sending, 0)
  // Also while it waits for the server.
  await terminal.control("t")
  await terminal.shows("You stopped this before it was sent. Press enter to send it.", 2_000)
  await terminal.enter()
  await terminal.shows(sending)
  await terminal.neverShows("Press enter to send it", (async () => {
    await sleep(3_000)
    await cable.plugIn()
    await terminal.shows(/Read this notes\.txt 15 bytes .*Ask for something else/, 60_000)
  })())
  await sleep(2_000)
  assert.equal(terminal.count("notes.txt 15 bytes"), 1)
}))

const LOST = "The connection to the server was lost."

/** Waits until the server says this about a session. */
async function until(session: string, is: (now: any) => boolean) {
  for (const deadline = Date.now() + 90_000; ; await sleep(200)) {
    const now = await look(session)
    if (is(now)) return
    if (Date.now() > deadline) throw new Error(`still ${JSON.stringify(now)}`)
  }
}

test("Alex returns after the connection was lost, and everything is there once", () => through(async (cable) => {
  const session = await startSession(await work(), "Once upon ... a time")
  const terminal = await laptop.opencode()
  await worksLocally(terminal)
  await signInOnPage(terminal, cable.url)
  await terminal.enter()
  // The prompt, and the start of the reply.
  await terminal.shows(/Once upon(?! a).*Once upon(?! a)/, 90_000)

  // Such as while the server restarts. Nobody has to see that.
  await terminal.neverShows(LOST, (async () => {
    await cable.unplug()
    await sleep(2_500)
    await cable.plugIn()
    await sleep(3_000)
  })())
  assert.equal(terminal.count("Once upon"), 2)

  // In the middle of a text, nothing arrives any more, and no connection ends.
  cable.silence()
  await terminal.shows(LOST)
  await terminal.shows("Agents keep working.")
  await terminal.capture("connection-lost")
  swarm.finishReply()
  await until(session, ({ state }) => state === "idle")
  await alex("POST", `/sessions/${session}/prompts`, { text: "$ echo missed\n$ echo later\nAll of it is here" })
  await allow(session)
  await until(session, ({ state }) => state === "asking")
  // Local work doesn't notice.
  await terminal.escape()
  await terminal.type("!")
  await terminal.command("echo still-$((40 + 4))")
  await terminal.shows("still-44")
  assert.doesNotMatch(terminal.line(), /connection|needs your answer/)
  await terminal.command("/swarm-pages")
  await terminal.shows("Can't reach")
  await terminal.enter()

  // The laptop has another network now. Its old connections stay silent. Enter came just before
  // that, so its attempt ends after 10 seconds, and the next one begins up to 15 later.
  cable.change()
  await terminal.shows("A remote agent needs your answer")
  assert.equal(terminal.notifications().length, 0)
  await openPage(terminal, "Needs your answer")
  await terminal.shows("The agent wants to run this")
  await terminal.control("y")
  await terminal.shows(/The agent wants to run this .*echo later/)
  await sleep(700)
  await terminal.escape()
  await terminal.shows(/Run echo missed You allowed this once missed .*Run echo later Asks first/)
  for (const [text, times] of [["Once upon a time", 1], ["Run echo missed", 1], ["Run echo later", 1], ["The agent wants to run", 1], [LOST, 0]] as const)
    assert.equal(terminal.count(text), times, `${text}\n${terminal.text()}`)
  await terminal.capture("connection-back")
  await terminal.control("y")
  await decide(terminal, "a")
  await terminal.shows(/All of it is here .*Ask for something else/)
  await terminal.shows(/● Ready/)
}))

test("what is on its way when an agent stops or loses its AI connection has a true end", () => through(async (cable) => {
  const spare = await connectAi(alex, "Spare too")
  const lost = await connectAi(alex, "Lost too")
  const session = await startSession(lost, "$ echo stopped")
  const terminal = await laptop.opencode()
  await signInOnPage(terminal, cable.url)
  await terminal.enter()
  await terminal.shows("The agent wants to run this", 90_000)

  // The agent stops while an answer gets lost.
  await terminal.control("y")
  await terminal.shows("Allow once")
  await sleep(700)
  cable.silence()
  await terminal.type("a")
  await terminal.shows("The connection was lost while your answer was sent.")
  await alex("POST", `/sessions/${session}/stop`)
  await until(session, ({ state, stopping }) => state === "idle" && !stopping)
  cable.change()
  const settled = terminal.shows(/Run echo stopped Failed This didn't need an answer any more .*Ask for something else/)
  await terminal.neverShows("the agent still waits for it", settled)

  // The AI connection goes while a prompt gets lost.
  cable.silence()
  await terminal.command("Hello penguins")
  await terminal.shows("The connection was lost while this was sent.")
  await alex("DELETE", `/ai-connections/${lost}`)
  cable.change()
  await terminal.shows(/disconnected\. Choose another one to continue\. .*This wasn't sent\. You can send it once you chose another AI connection\. Hello penguins/)
  assert.doesNotMatch(terminal.line(), /Press enter to send it|Finding out/)
  await terminal.capture("prompt-without-connection")

  const choose = async () => {
    await terminal.control("o")
    await terminal.shows("Which AI connection should it use?")
    await terminal.command("Spare too")
    await terminal.shows("Model for Spare too")
  }
  // The choice gets lost, then only the answer to it.
  await choose()
  cable.silence()
  await terminal.command("other-model")
  await terminal.shows("The connection was lost while you chose another AI connection.")
  cable.change()
  // The conversation shows to the left of its lines.
  await terminal.shows(/Spare too wasn't chosen .*before your choice arrived, so .*nothing changed\./)
  await terminal.shows("ctrl+o choose AI connection")
  assert.equal((await look(session)).aiConnectionId, null)
  await choose()
  cable.loseAnswers()
  await terminal.command("other-model")
  await terminal.shows("The connection was lost while you chose another AI connection.")
  cable.change()
  // What Alex typed is back, and still nothing was sent without them. So the agent is still stopped.
  await terminal.shows(/● Stopped .* other-model .*Hello penguins enter send/)
  assert.doesNotMatch(terminal.line(), /wasn't sent|Choose another one|Finding out/)
  const { aiConnectionId, model, waiting } = await look(session)
  assert.deepEqual([aiConnectionId, model, waiting], [spare, "other-model", []])
  await terminal.enter()
  await terminal.shows(/Hello penguins Hello penguins .*Ask for something else/, 60_000)
  assert.equal(terminal.count("Hello penguins"), 2)
}))

test("a laptop that was closed shows what happened as soon as it opens", () => through(async (cable) => {
  const session = await startSession(await work(), "Before ... it closed")
  const terminal = await laptop.opencode()
  await signInOnPage(terminal, cable.url)
  await terminal.enter()
  await terminal.shows(/Before(?! it| \.)/, 90_000)
  terminal.sleeps()
  swarm.finishReply()
  await until(session, ({ state }) => state === "idle")
  await alex("POST", `/sessions/${session}/prompts`, { text: "$ echo asleep\nDone" })
  await until(session, ({ state }) => state === "asking")
  await sleep(15_000)
  cable.change()
  terminal.wakes()
  const back = terminal.shows(/Before it closed .*The agent wants to run this .*echo asleep/, 12_000)
  await terminal.neverShows(LOST, back)
  await terminal.capture("awake")
  assert.equal(terminal.count("Before it closed"), 1)
  assert.equal(terminal.count("The agent wants to run this"), 1)
}))

test("nothing is sent twice or lost when the connection breaks meanwhile", () => through(async (cable) => {
  const session = await startSession(await work(), "Ready")
  const terminal = await laptop.opencode()
  await signInOnPage(terminal, cable.url)
  await terminal.enter()
  await terminal.shows(/● Ready/, 90_000)
  const prompts = async () => {
    const { body } = await alex.send("GET", `/sessions/${session}/entries?after=0`)
    let text = ""
    for await (const part of body!.pipeThrough(new TextDecoderStream())) if ((text += part).includes('"ready"')) break
    return text.split("\n").filter((line) => line.includes('"type":"prompt"')).map((line) => JSON.parse(line).text)
  }
  const unsure = "The connection was lost while this was sent. Finding out whether it arrived"

  // It arrives, and only the answer is lost.
  cable.loseAnswers()
  await terminal.command("First")
  await terminal.shows(unsure)
  await terminal.capture("prompt-unsure")
  // Alex can look elsewhere meanwhile.
  await terminal.escape()
  await terminal.shows("Ask anything")
  await until(session, ({ state, waiting }) => state === "idle" && !waiting.length)
  cable.change()
  await terminal.command("/swarm-pages")
  await terminal.shows("Remote sessions")
  await terminal.enter()
  await terminal.shows(/First .*Ask for something else/)
  assert.deepEqual(await prompts(), ["Ready", "First"])

  // It never arrives. Nothing sends it later without Alex.
  cable.silence()
  await terminal.command("Second")
  await terminal.shows(unsure)
  cable.change()
  await terminal.shows("The connection was lost before this was sent. Press enter to send it.")
  await terminal.capture("prompt-not-sent")
  await sleep(3_000)
  assert.deepEqual(await prompts(), ["Ready", "First"])
  await terminal.enter()
  await terminal.shows(/Second .*Second .*Ask for something else/)
  assert.deepEqual(await prompts(), ["Ready", "First", "Second"])

  // The same for answers.
  await terminal.type("$ echo one\n")
  await terminal.type("$ echo two")
  await terminal.enter()
  await terminal.shows("The agent wants to run this", 90_000)
  await terminal.control("y")
  await terminal.shows(/echo one .*Allow once/)
  await sleep(700)
  cable.loseAnswers()
  await terminal.type("a")
  await terminal.shows("The connection was lost while your answer was sent.")
  await until(session, ({ state }) => state === "asking")
  cable.change()
  await terminal.shows(/Run echo one You allowed this once .*The agent wants to run this .*echo two/)
  await terminal.control("y")
  await terminal.shows(/echo two .*Allow once/)
  await sleep(700)
  cable.silence()
  await terminal.type("a")
  await terminal.shows("The connection was lost while your answer was sent.")
  cable.change()
  await terminal.shows("The connection was lost before your answer arrived, so the agent still waits for it.")
  await terminal.shows("Allow once")
  assert.equal((await look(session)).state, "asking")
  await decide(terminal, "a")
  await terminal.shows(/Run echo two You allowed this once two/)
}))

test("two devices and a browser show the same session, and any of them can continue it", async () => {
  const desktop = await Computer.start()
  try {
    const session = await startSession(await work(), "$ echo first", "One is done")
    // Other tests leave some behind.
    const before = (await devices()).length
    const [here, there] = [await laptop.opencode(), await desktop.opencode()]
    for (const terminal of [here, there]) {
      await signInOnPage(terminal)
      await terminal.enter()
      await terminal.shows(/The agent wants to run this .*echo first/, 90_000)
    }
    assert.equal((await devices()).length, before + 2)
    // Alex opened the question here, and answers it there.
    await here.control("y")
    await here.shows(/echo first .*Allow once/)
    await there.control("y")
    await decide(there, "a")
    await here.shows("You allowed this once esc conversation")
    await here.escape()
    const both = async (pattern: RegExp) => {
      for (const terminal of [here, there]) await terminal.shows(pattern)
    }
    await both(/Run echo first You allowed this once first .*One is done .*Ask for something else/)

    // Each of them goes on, and so does the browser.
    await there.command("From the desktop")
    await both(/From the desktop .*From the desktop .*Ask for something else/)
    await here.command("From the laptop")
    await both(/From the laptop .*From the laptop .*Ask for something else/)
    await alex("POST", `/sessions/${session}/prompts`, { text: "From the browser" })
    await both(/From the browser .*From the browser .*Ask for something else/)
    for (const terminal of [here, there]) {
      await terminal.shows(/● Ready/)
      assert.equal(terminal.count("From the desktop"), 2)
      assert.equal(terminal.count("From the laptop"), 2)
      assert.equal(terminal.count("From the browser"), 2)
    }
    const conversation = (terminal: Terminal) => terminal.line().replace(/^.*● Ready/, "")
    // Each asks for the used tokens by itself, every two seconds.
    for (let tries = 0; tries < 50 && conversation(here) !== conversation(there); tries += 1) await sleep(100)
    assert.equal(conversation(here), conversation(there))
    await here.capture("two-devices-laptop")
    await there.capture("two-devices-desktop")

    // Closing one changes nothing for the other.
    await here.close()
    await there.command("Still here")
    await there.shows(/Still here .*Still here .*Ask for something else/)
  } finally {
    await desktop.stop()
  }
})

test("a session says when its machine is offline, and whether there may be more", async () => {
  await startSession(await work(), "Penguins live ... in the south.")
  const terminal = await laptop.opencode()
  await signInOnPage(terminal)
  await terminal.enter()
  await terminal.shows(/Penguins live(?! \.| in)/, 90_000)
  await swarm.stopWorker()
  try {
    await terminal.shows(/● Offline .*This machine is offline The agent may have done more than you see here/, 60_000)
    assert.doesNotMatch(terminal.line(), /Working…|connection to the server/)
    await terminal.capture("offline")
    await terminal.tab()
    await terminal.shows(/● Offline · Linux containers/)
  } finally {
    swarm.startWorker()
  }
  await terminal.enter()
  await terminal.hides("This machine is offline")
  // Its worker started again, which always stops an agent that was at work.
  await terminal.shows(/● Stopped .*Nothing it was doing goes on by itself\. Send a prompt to continue\./, 60_000)
  await terminal.hides("still on its way")
  assert.doesNotMatch(terminal.line(), /may have done more|offline|Working…/)
  assert.equal(terminal.count("Send a prompt to continue."), 1)
  swarm.finishReply()
  await terminal.capture("interrupted")
})

test("a plugin and a server that are too different say which one to update", async () => {
  // The plugin and the server have the same number.
  const { headers } = await fetch(`${swarm.url}/api/device/machines`)
  assert.equal(headers.get("swarm-device-version"), String(VERSION))

  // A server from before there was a number. This plugin would send it prompts twice.
  const asked = new Set<string>()
  const old = createWebServer((request, response) => {
    asked.add(`${request.method} ${request.url}`)
    response.end("[]")
  })
  await new Promise<void>((ready) => old.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((old.address() as AddressInfo).port)
    const terminal = await laptop.opencode()
    await terminal.shows("The swarm needs an update")
    await terminal.command("/swarm")
    await terminal.shows(/The swarm isn't available .*is too old for the swarm's plugin in this OpenCode\. .*update the server\./)
    await terminal.capture("server-too-old")
    await terminal.enter()
    await terminal.hides("The swarm isn't available")
    await worksLocally(terminal)
    await terminal.command("/swarm-sign-out")
    await terminal.shows("Sign out of the swarm?")
    await terminal.enter()
    await terminal.shows("Signed out of the swarm.")
    assert.ok([...asked].every((one) => /GET|sign-out/.test(one)), [...asked].join())
    await terminal.close()
  } finally {
    old.closeAllConnections()
    old.close()
  }

  // A plugin that the real server doesn't work with any more.
  const source = join(laptop.home, "plugin/src/server.ts")
  const now = await readFile(source, "utf8")
  await writeFile(source, now.replace(`export const VERSION = ${VERSION}`, "export const VERSION = 0"))
  try {
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("Enter the address of the server.")
    await terminal.command(swarm.url)
    await terminal.shows(/plugin in OpenCode is too old for this server\. Update the plugin, then restart/)
    await terminal.capture("plugin-too-old")
    await terminal.close()
  } finally {
    await writeFile(source, now)
  }
})

test("without the plugin, OpenCode and its sessions are as before", async () => {
  await startSession(await work(), "Ready")
  const remove = () => laptop.configure({ plugins: [] })
  const isBefore = async (terminal: Terminal) => {
    await terminal.shows("local-42")
    assert.doesNotMatch(terminal.line(), /swarm|remote/i)
    await terminal.type("!")
    await terminal.command("echo without-$((40 + 5))")
    await terminal.shows("without-45")
    await terminal.command("/swarm-pages")
    await sleep(1_000)
    assert.doesNotMatch(terminal.line(), /Remote sessions|Open the swarm/)
  }
  try {
    // While its page is open.
    let terminal = await laptop.opencode()
    await worksLocally(terminal)
    await signInOnPage(terminal)
    await terminal.enter()
    await terminal.shows(/● Ready/, 90_000)
    await remove()
    await isBefore(terminal)
    await terminal.close()

    // Its panel was the last thing open when OpenCode ended.
    await laptop.configure()
    terminal = await laptop.opencode()
    await worksLocally(terminal)
    await terminal.command("/swarm-pages")
    await terminal.shows("Remote sessions")
    await terminal.close()
    await remove()
    const [id] = laptop.runIn("project", "session", "list").match(/ses_\w+/)!
    terminal = await laptop.opencode("project", "--session", id)
    await isBefore(terminal)
    await terminal.close()

    // Only this stays, with the folders of machines, and nothing else has the token.
    const left = (await readdir(dirname(laptop.account))).filter((name) => name !== "sessions")
    assert.deepEqual(left, ["device.json"])
    const { token } = JSON.parse(await readFile(laptop.account, "utf8"))
    const found = execFileSync("grep", ["-rlaF", "-e", token, laptop.home], { encoding: "utf8" })
    assert.deepEqual(found.trim().split("\n"), [laptop.account])
  } finally {
    await laptop.configure()
  }
})

test("someone who has the plugin where it was before hears where it belongs", async () => {
  const old = join(dirname(laptop.settings), "cli.json")
  const before = await readFile(old, "utf8")
  const plugins = [join(laptop.home, "plugin")]
  try {
    // In both places, it is there once and has nothing to say.
    await writeFile(old, JSON.stringify({ plugins }))
    let terminal = await laptop.opencode()
    await worksLocally(terminal)
    await terminal.type("/swarm-sign")
    await terminal.shows("End this device's access to the swarm")
    assert.equal(terminal.line().split("End this device's access to the swarm").length, 2)
    await sleep(12_000)
    assert.doesNotMatch(terminal.line(), /has to move/)
    await terminal.close()

    await laptop.configure({ plugins: [] })
    terminal = await laptop.opencode()
    await terminal.shows("OpenCode Swarm has to move in your settings")
    await terminal.capture("plugin-moved")
    // Signing in still works, and says what can't open like this.
    await rm(laptop.account, { force: true })
    await alex("POST", "/device-requests/answer", { code: await askForCode(terminal), approve: true })
    await terminal.shows("Looking whether remote sessions can open here")
    // It gives the other part of the plugin time to start, which never does like this.
    await terminal.shows("Remote sessions can't open here", 60_000)
    await terminal.close()

    // Once is enough.
    terminal = await laptop.opencode()
    await sleep(12_000)
    assert.doesNotMatch(terminal.line(), /has to move/)
    await terminal.close()
  } finally {
    await writeFile(old, before)
    await laptop.configure()
  }
})

test("a question that this version doesn't know can't be allowed", async () => {
  const session = { id: "s", title: "New things", machineName: "Somewhere", model: "m", state: "asking", stopping: false }
  const asks = { type: "asks", tool: "none", name: "shell", similar: [], subagent: false }
  const entries = [
    { type: "started" },
    { type: "hologram", id: "h", shape: { sides: 3 } },
    { type: "text", id: "t", text: "Known", mood: "good" },
    { ...asks, id: "q", kind: "lend", input: { command: "ls", also: "your browser" } },
    { type: "text", id: 7 },
  ]
  const answers: string[] = []
  const server = standIn((request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (request.method !== "GET") answers.push(path)
    if (path === "/questions") return response.end(JSON.stringify([{ id: "q", sessionId: "s", title: "New things", machineName: "Somewhere" }]))
    if (path === "/sessions") return response.end(JSON.stringify([session]))
    if (path === "/sessions/s") return response.end(JSON.stringify({ ...session, waiting: [], answered: [] }))
    if (!path.startsWith("/sessions/s/entries")) return response.writeHead(204).end()
    for (const [index, entry] of entries.entries()) response.write(`${JSON.stringify({ ...entry, number: index + 1 })}\n`)
    response.write('null\n7\n{"type":"ready"}\n')
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((server.address() as AddressInfo).port)
    const terminal = await laptop.opencode()
    await openPage(terminal, "New things")
    await terminal.shows("The agent asks something")
    await terminal.control("y")
    await terminal.shows(/The agent asks something .*your browser .*you can't answer it here\. Update the plugin/)
    await terminal.capture("unknown-question")
    await sleep(700)
    for (const key of ["a", "s", "r"]) await terminal.type(key)
    await sleep(500)
    assert.deepEqual(answers, [])
    assert.doesNotMatch(terminal.line(), /Allow once|Refuse/)
    await terminal.escape()
    await terminal.shows(/Known .*The agent asks something/)
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("asking in the background is light, silent and ends with the sign-in", async () => {
  const asked: number[] = []
  let status = 503
  let open = 0
  let most = 0
  const server = standIn(async (request, response) => {
    if (request.url !== "/api/device/questions") return response.writeHead(204).end()
    asked.push(Date.now())
    most = Math.max(most, ++open)
    await sleep(300)
    open -= 1
    response.writeHead(status, { "content-type": "application/json" })
    response.end(status === 200 ? "[]" : JSON.stringify({ error: "Not now." }))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const until = async (count: number) => {
    for (const deadline = Date.now() + 60_000; asked.length < count; await sleep(50))
      if (Date.now() > deadline) throw new Error(`asked ${asked.length} times`)
  }
  try {
    const terminal = await laptop.opencode()
    await sleep(6_000)
    assert.deepEqual(asked, [], "asked without being signed in")
    await signedInTo((server.address() as AddressInfo).port)
    await until(2)
    assert.ok(asked[1]! - asked[0]! > 9_000, "asked again too soon after a problem")
    status = 200
    await until(4)
    assert.ok(asked[3]! - asked[2]! > 4_500)
    assert.equal(most, 1)
    // Someone ended this device. The next command says so, and nothing else does.
    status = 401
    await sleep(9_000)
    const before = asked.length
    await sleep(12_000)
    assert.equal(asked.length, before)
    assert.doesNotMatch(terminal.text(), /swarm|sign|reach|not now/i)
    await worksLocally(terminal)
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("an old question stays within reach, and an answer that is too late says so", async () => {
  // A subagent may wait while the agent goes on, for longer than a test can.
  const late = "This was already answered, or the agent doesn't need an answer any more."
  const session = { id: "s", title: "Long work", machineName: "Somewhere", model: "m", state: "asking", stopping: false }
  const asks = { type: "asks", id: "q", tool: "none", name: "shell", subagent: true }
  const entries = [
    { type: "started" },
    { ...asks, input: { command: "the old one", timeout: 5 }, similar: ["the *", "two\nlines"] },
    ...Array.from({ length: 500 }, (_, n) => ({ type: "text", id: `t${n}`, text: `Part ${n}` })),
  ]
  const answers: unknown[] = []
  const server = standIn(async (request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (path === "/machines") return response.end("[]")
    if (path === "/questions")
      return response.end(JSON.stringify([{ id: "q", sessionId: "s", title: "Long work", machineName: "Somewhere" }]))
    if (path === "/sessions") return response.end(JSON.stringify([session]))
    if (path === "/sessions/s") return response.end(JSON.stringify({ ...session, waiting: [], answered: [] }))
    if (path === "/sessions/s/entries?after=0") {
      for (const [index, entry] of entries.entries()) response.write(`${JSON.stringify({ ...entry, number: index + 1 })}\n`)
      return response.write('{"type":"ready"}\n')
    }
    let body = ""
    for await (const part of request) body += part
    answers.push([path, JSON.parse(body)])
    response.writeHead(409).end(JSON.stringify({ error: late }))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((server.address() as AddressInfo).port)
    const terminal = await laptop.opencode()
    await openPage(terminal, "Long work")
    await terminal.shows("Part 499")
    await terminal.control("y")
    await terminal.shows(/A subagent wants to run this .*the old one .*timeout .*5 .*the \* two⟨U\+000A⟩lines/)
    await sleep(500)
    await terminal.escape()
    await terminal.shows(/Part 499 .*A subagent wants to run this .*the old one/)
    await terminal.control("y")
    await terminal.shows("Allow once")
    // Too soon to have read it.
    await terminal.escape()
    await terminal.shows("Press ctrl+y")
    await terminal.type("\x19a")
    // Someone who goes on typing isn't answering.
    for (let key = 0; key < 8; key += 1) {
      await sleep(150)
      await terminal.type("a")
    }
    await sleep(700)
    assert.deepEqual(answers, [])
    // The palette also leads there, however often.
    await terminal.escape()
    await terminal.shows("Press ctrl+y")
    await terminal.control("p")
    await sleep(500)
    await terminal.type("Answer a remote")
    await terminal.shows("See what an age")
    await terminal.enter()
    await terminal.shows("Allow once")
    await sleep(700)
    await terminal.type("a")
    await terminal.shows(late)
    assert.deepEqual(answers, [["/sessions/s/questions/q", { answer: "once", reason: "" }]])
    await terminal.capture("too-late")
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("a prompt that waits for a place says why, and can be taken back", async () => {
  const problem = "You already run as many sandboxes as you may. To take it back, stop the session."
  const full = { for: "share", reason: "You run too many." }
  const personal = [{ ...MINE[0], name: "Personal sandbox" }, { id: "g", name: "Games", unavailable: null, full }]
  const session = {
    ...{ id: "s", title: "Later", machineId: "m", machineName: "Somewhere", model: "m", state: "starting", stopping: false },
    ...{ problem, waits: { for: "share", since: new Date().toISOString() }, waiting: [{ id: "p", text: "Do it" }], answered: [] },
  }
  const stopped: string[] = []
  const server = standIn((request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (request.method === "POST") {
      stopped.push(path)
      return response.writeHead(204).end()
    }
    if (path === "/machines")
      return response.end(
        JSON.stringify([{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal }]),
      )
    if (path === "/questions") return response.end("[]")
    if (path === "/sessions") return response.end(JSON.stringify([session]))
    if (path === "/sessions/s") return response.end(JSON.stringify(session))
    response.write('{"type":"ready"}\n')
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    const { port } = server.address() as AddressInfo
    await signedInTo(port)
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows(/Somewhere, Personal sandbox Linux/)
    await terminal.shows(/Somewhere, Games Linux Has to wait for a place/)
    await terminal.escape()
    await terminal.command("/swarm-pages")
    await terminal.shows(/Later/)
    await terminal.enter()
    await terminal.shows(problem)
    await terminal.shows(`You see your sandboxes at http://127.0.0.1:${port}/machines/m`)
    await terminal.capture("waits-for-a-place")
    await terminal.control("s")
    await eventually("the stop arrives", () => stopped.length > 0)
    assert.deepEqual(stopped, ["/sessions/s/stop"])
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("only a deliberate answer counts, for the question on the screen", async () => {
  // Slow answers and two questions at once need a server that does it at the right moment.
  const session = { id: "s", title: "Two things", machineName: "Somewhere", model: "m", state: "asking", stopping: false }
  const asks = { type: "asks", tool: "none", name: "shell", similar: [], subagent: false }
  const long = Array.from({ length: 80 }, (_, n) => `line-${n}`).join("\n")
  const lines: ((entry: object) => void)[] = []
  let number = 0
  const answers: string[] = []
  let arrive = () => {}
  const server = standIn(async (request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (path === "/machines") return response.end("[]")
    if (path === "/questions")
      return response.end(
        JSON.stringify(["one", "two"].map((id) => ({ id, sessionId: "s", title: "Two things", machineName: "Somewhere" }))),
      )
    if (path === "/sessions") return response.end(JSON.stringify([session]))
    if (path === "/sessions/s") return response.end(JSON.stringify({ ...session, waiting: [], answered: [] }))
    if (path.startsWith("/sessions/s/entries")) {
      const say = (entry: object) => void response.write(`${JSON.stringify({ ...entry, number: ++number })}\n`)
      lines.push(say)
      say({ ...asks, id: "one", input: { command: "the first" } })
      say({ ...asks, id: "two", input: { command: long } })
      for (let n = 0; n < 400; n += 1) say({ type: "text", id: `t${n}`, text: `Part ${n}` })
      return response.write('{"type":"ready"}\n')
    }
    let body = ""
    for await (const part of request) body += part
    answers.push(`${path.split("/").at(-1)} ${JSON.parse(body).answer}`)
    await new Promise<void>((done) => (arrive = done))
    response.writeHead(204).end()
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await signedInTo((server.address() as AddressInfo).port)
    const terminal = await laptop.opencode()
    await terminal.shows("Remote agents wait for 2 answers")
    await openPage(terminal, "Two things")
    await terminal.shows("Part 399")
    await terminal.control("y")
    await terminal.shows(/the first .*Allow once/)
    await sleep(700)

    // Leaving the button before letting go changes one's mind.
    const button = terminal.find("Allow once")
    await terminal.mouse("press", button)
    await terminal.mouse("drag", { x: button.x + 1, y: button.y })
    await terminal.mouse("drag", { x: button.x + 1, y: button.y - 4 })
    await terminal.mouse("release", { x: button.x + 1, y: button.y - 4 })
    // Neither does an answer hide in a word that someone writes after a pause.
    await terminal.type("w")
    await sleep(100)
    await terminal.type("a")
    await sleep(300)
    assert.deepEqual(answers, [])

    // The other question can go first, but not before all of it was on the screen.
    await sleep(700)
    await terminal.type("n")
    await terminal.shows(/line-0 .*more lines below/)
    await decide(terminal, "a")
    await terminal.shows("Read it to the end first, then you can allow it.")
    assert.deepEqual(answers, [])
    await sleep(700)
    await terminal.type("n")
    await terminal.shows("the first")

    // A refusal on its way can't become a permission.
    await decide(terminal, "r")
    await terminal.shows("Reason")
    await terminal.type("Not that")
    await terminal.enter()
    await terminal.shows("Sending your answer")
    await terminal.escape()
    await terminal.shows("Press ctrl+y")
    await terminal.control("y")
    await terminal.shows(/the first .*Allow once/)
    await decide(terminal, "a")
    await terminal.shows("Your earlier answer is still on its way.")
    assert.deepEqual(answers, ["one refuse"])
    // When it arrives, the person looks at the other one, and stays there.
    await terminal.type("n")
    await terminal.shows("line-0")
    arrive()
    await sleep(1_000)
    await terminal.shows("line-0")

    // Answered elsewhere, long ago in the conversation, and it still says what happened.
    for (const say of lines) say({ type: "settled", id: "two", answer: "once" })
    await terminal.shows("You allowed this once esc conversation")
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("Alex hears of a machine once, sets it up on the web page and works there", async () => {
  await work()
  const [{ id: person }] = (await alex("GET", "/people")).filter((one: { username: string }) => one.username === "alex")
  const [{ id: host }] = (await alex("GET", "/hosts")).filter((one: { name: string }) => one.name === "Home server")
  await alex("POST", `/hosts/${host}/machines`, { name: "Spare", system: "linux" })
  const { machines } = await alex("GET", `/hosts/${host}`)
  const spare = machines.find(({ name }: { name: string }) => name === "Spare").id
  const settings = `/hosts/${host}/machines/${spare}`
  await alex("PATCH", settings, { sandboxes: await swarm.sandboxes("alpine:3.20"), network: { network: "proxy" } })
  await alex("PUT", `${settings}/access/person-${person}`)
  try {
    let terminal = await laptop.opencode()
    await signIn(terminal)
    await terminal.shows("You can use another machine")
    await terminal.shows("Set up Spare once")
    await terminal.capture("machine-to-set-up")
    await terminal.command("/swarm")
    await terminal.shows(/Linux containers Linux, Through the proxy/)
    await terminal.shows(/Set up Spare Linux, Through the proxy/)
    await terminal.type("Spare")
    await terminal.enter()
    await terminal.shows("Set up Spare first")
    await terminal.capture("set-up")
    assert.deepEqual(await laptop.opened(), [])
    await terminal.enter()
    await terminal.hides("Set up Spare first")
    assert.deepEqual(await laptop.opens(), [`${swarm.url}/set-up?machine=${spare}`])

    const { id: sandboxId } = await alex("POST", `/machines/${spare}/set-up`)
    await terminal.command("/swarm")
    await terminal.shows(/ Spare Linux, Through the proxy/)
    assert.doesNotMatch(terminal.line(), /Set up Spare Linux/)
    await terminal.type("Spare")
    await terminal.enter()
    await terminal.shows("Which AI connection should it use? ")
    await terminal.command("Work")
    await terminal.shows("You can still type a model's name.")
    await terminal.type("\x15")
    await terminal.command("test-model")
    await terminal.shows("New session on Spare")
    await terminal.enter()
    await terminal.shows(/Spare · test-model/i)
    await terminal.command("In my own sandbox")
    await terminal.shows(/In my own sandbox .*In my own sandbox/, 90_000)
    const [{ id }] = await alex("GET", "/sessions")
    assert.equal((await look(id)).sandboxId, sandboxId)
    await terminal.close()

    // Once is enough, also after a restart.
    terminal = await laptop.opencode()
    await terminal.neverShows("Set up Spare", sleep(8_000))
    await terminal.close()
    // One that opened too early may have come late, but would be here by now.
    assert.deepEqual(await laptop.opened(), [])
    await alex("DELETE", `/sandboxes/${sandboxId}`, { sessions: [id] })
  } finally {
    await alex("DELETE", `${settings}/access/person-${person}`)
  }
})

test("someone without any machine set up learns what to do, also without a browser", async () => {
  const machine = { id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: [] }
  const all: object[] = [machine, { ...machine, id: "other", name: "Elsewhere" }]
  const server = standIn((request, response) => {
    response.end(JSON.stringify(request.url === "/api/device/machines" ? all : []))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const { port } = server.address() as AddressInfo
  const noBrowser = join(laptop.home, "no-browser")
  try {
    await signedInTo(port)
    const terminal = await laptop.opencode()
    const choose = async () => {
      await terminal.command("/swarm")
      await terminal.shows(/Set up Somewhere .*Set up Elsewhere/)
      await terminal.command("Elsewhere")
      await terminal.shows("Set up Elsewhere first")
    }
    await choose()
    await terminal.escape()
    await terminal.hides("Set up Elsewhere first")
    assert.deepEqual(await laptop.opened(), [])
    await choose()
    await terminal.enter()
    await terminal.hides("Set up Elsewhere first")
    assert.deepEqual(await laptop.opens(), [`http://127.0.0.1:${port}/machines/other`])
    for (const one of all) Object.assign(one, { setUpPage: true })
    await choose()
    await terminal.enter()
    await terminal.hides("Set up Elsewhere first")
    assert.deepEqual(await laptop.opens(), [`http://127.0.0.1:${port}/set-up?machine=other`])

    // Such as over SSH.
    await writeFile(noBrowser, "")
    await choose()
    await terminal.enter()
    await terminal.shows("The browser didn't open")
    await terminal.shows(`Open http://127.0.0.1:${port}/set-up?machine=other yourself`)
    await terminal.close()
    assert.deepEqual(await laptop.opened(), [])
  } finally {
    await rm(noBrowser, { force: true })
    server.closeAllConnections()
    server.close()
  }
})

test("shared models say where they need an update before anyone chooses one", async () => {
  const why = 'Shared local models don\'t work on "Somewhere" yet. An administrator has to update its host.'
  const outdated = [{ machine: "m", why }]
  const answers: Record<string, unknown> = {
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: MINE }],
    "/ai-connections?withSignIns=true": [{ id: "s", name: "Shared local models", machines: [], outdated }],
  }
  const asked: string[] = []
  const server = standIn((request, response) => {
    const path = request.url!.replace("/api/device", "")
    asked.push(path)
    response.end(JSON.stringify(answers[path] ?? []))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const { port } = server.address() as AddressInfo
  try {
    await signedInTo(port)
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("Somewhere")
    await terminal.enter()
    await terminal.shows(/Shared local models.*Its host needs an update/)
    await terminal.capture("shared-models-old-host")
    await terminal.enter()
    await terminal.shows(/Shared local models don't work on "Somewhere"/)
    await terminal.enter()
    await terminal.shows("Which AI connection should it use?")
    assert.ok(!asked.some((path) => path.endsWith("/models")))
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("signing in first only ever opens a page of the server itself", async () => {
  const answers: Record<string, unknown> = {
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: MINE }],
    "/ai-connections?withSignIns=true": [{ id: "a/b", name: "Your Claude plan", signInAt: ".evil.example/" }],
  }
  const server = standIn((request, response) => {
    response.end(JSON.stringify(answers[request.url!.replace("/api/device", "")] ?? []))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const { port } = server.address() as AddressInfo
  try {
    await signedInTo(port)
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows("Somewhere")
    await terminal.enter()
    await terminal.shows(/Your Claude plan.*Sign in first/)
    await terminal.enter()
    await terminal.shows("Your Claude plan needs you to sign in")
    await terminal.enter()
    await terminal.hides("needs you to sign in")
    assert.deepEqual(await laptop.opens(), [`http://127.0.0.1:${port}/ai/claude/a%2Fb`])
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("a model comes from the list, and a lost answer doesn't start two agents", async () => {
  // What the real server only does with a real AI service, or when a connection breaks.
  const asked: { promptId: string }[] = []
  const looked: string[] = []
  const answers: Record<string, unknown> = {
    "/sessions": [],
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: MINE }],
    "/ai-connections?withSignIns=true": [{ id: "a", name: "Work" }],
    "/ai-connections/a/models": [{ id: "small-1", name: "Small" }, { id: "large-1", name: "Large" }],
  }
  let arrived = false
  const server = standIn(async (request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (path.startsWith("/prompts/")) {
      looked.push(path.split("/").at(-1)!)
      if (arrived) return response.end(JSON.stringify({ sessionId: "new" }))
      return response.writeHead(404).end(JSON.stringify({ error: "This doesn't exist." }))
    }
    if (path === "/sessions/new") return response.end(JSON.stringify({ ...answers, title: "It started", state: "working" }))
    if (request.method === "GET") return response.end(JSON.stringify(answers[path] ?? []))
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
    await terminal.shows("The connection was lost before the session started. Press enter to start it.")
    // What was typed is still there, and nothing was sent again by itself.
    await terminal.shows("Do it once")
    const [{ promptId, ...first }] = asked as [{ promptId: string }]
    assert.deepEqual(first, { machineId: "m", sandboxId: "s", aiConnectionId: "a", model: "large-1", text: "Do it once" })
    assert.deepEqual([asked.length, looked], [1, [promptId]])
    // The server can tell that it is the same one. This time it arrives.
    arrived = true
    await terminal.enter()
    await terminal.shows("It started")
    assert.deepEqual(asked.map((one) => one.promptId), [promptId, promptId])
    // Another one isn't the same, whatever it says.
    await terminal.escape()
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("OpenCode says that a sandbox is still starting", { skip: !onQemu && "containers start at once" }, async () => {
  const connection = await work()
  const terminal = await laptop.opencode()
  await signIn(terminal)
  const held = swarm.holdNextVirtualMachine()
  const { id } = await alex("POST", "/sessions", {
    machineId: machine,
    aiConnectionId: connection,
    model: "test-model",
    text: "$ echo slow-start\nThere at last",
  })
  // Its agent would only give it a title once it runs.
  swarm.database(`UPDATE sessions SET title = 'Slow to start' WHERE id = '${id}'`)
  const goOn = await held
  try {
    await openSession(terminal, "Slow to start")
    await terminal.shows(/\$ echo slow-start .*Getting the agent and its sandbox ready…/)
    // Longer than anything else here needs, and it still says so.
    await sleep(15_000)
    assert.equal((await alex("GET", `/sessions/${id}`)).state, "starting")
    await terminal.shows("Getting the agent and its sandbox ready…")
    await terminal.capture("starting")
  } finally {
    goOn()
  }
  await terminal.shows(/The agent wants to run this\. .*echo slow-start .*Allow once/, 60_000)
  await terminal.answer("\r")
  await terminal.shows("There at last")
  await terminal.close()
})

/** A repository on the laptop, as if Alex had cloned it. */
async function cloneHere(name: string, address: string, branch = "main") {
  const here = join(laptop.home, name)
  await mkdir(join(here, "src"), { recursive: true })
  await writeFile(join(here, "README.md"), "# Local shop\n")
  await writeFile(join(here, "src/index.ts"), "")
  laptop.git(name, "init", "-q", "-b", branch)
  laptop.git(name, "add", "-A")
  laptop.git(name, "commit", "-qm", "Open the shop")
  laptop.git(name, "remote", "add", "origin", address)
  laptop.git(name, "update-ref", `refs/remotes/origin/${branch}`, "HEAD")
  laptop.git(name, "branch", "-q", `--set-upstream-to=origin/${branch}`)
  return here
}

test("a remote agent starts from the repository that Alex works in", async () => {
  const [{ id: host }] = await alex("GET", "/hosts")
  const change = async (image: string, network: object) => {
    const sandboxes = await swarm.sandboxes(image, 1000, 256)
    await alex("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes, network })
    // Only a new sandbox gets the image.
    const { personal } = await alex("GET", `/machines/${machine}`)
    const sandbox = `/sandboxes/${personal[0].id}`
    const sessions = (await alex("GET", `${sandbox}/sessions`)).map(({ id }: { id: string }) => id)
    await alex("POST", `${sandbox}/reset`, { sessions })
  }
  await change("swarm-test-git-hosts", { network: "proxy", publicInternet: false, destinations: ["git.test"] })
  await work()
  const here = await cloneHere("shop", "git@git.test:shop", "sale")
  await writeFile(join(here, "README.md"), "# Our shop\n")
  laptop.git("shop", "commit", "-qam", "Rename it")
  await writeFile(join(here, "src/index.ts"), "started()\n")
  await writeFile(join(here, "notes.txt"), "")

  const terminal = await laptop.opencode("shop/src")
  await signInOnPage(terminal)
  await terminal.type("n")
  await terminal.shows(/Linux containers Linux, Through the proxy Online/)
  await terminal.enter()
  await terminal.shows("Which AI connection should it use? ")
  await terminal.enter()
  await terminal.shows("You can still type a model's name.")
  // Instead of the one from the last session, if an earlier test had one.
  await terminal.type("\x15")
  await terminal.command("test-model")
  await terminal.shows(/What should the agent start with\? .*This repository git\.test\/shop/)
  await terminal.shows(/Another repository or branch .*An empty folder/)
  await terminal.capture("repository")
  await terminal.enter()
  await terminal.shows(/Model test-model Repository/)
  await terminal.shows(/Repository https:\/\/git\.test\/shop Branch sale/)
  await terminal.shows("The repository has to be public.")
  for (const missing of [
    "Changes in 1 file that aren't committed",
    "New files that aren't committed",
    "1 commit that isn't pushed to sale",
    "This goes by what your computer last knew",
  ])
    await terminal.shows(missing)
  await terminal.type("$ cat README.md")
  await terminal.type("\n")
  await terminal.type("It is a shop.")
  await terminal.capture("new-session-repository")
  await terminal.enter()

  /** Has the Git host answer, once it was asked. */
  const cloned = async () => {
    await terminal.shows(/● Cloning .*Cloning the repository…/, 60_000)
    assert.doesNotMatch(terminal.text(), /ctrl\+g/)
    await swarm.finishClone()
    await terminal.hides("● Cloning")
  }
  await terminal.shows(/● Cloning/, 60_000)
  await terminal.capture("cloning")
  await cloned()
  // Only the laptop still knows that branch.
  await terminal.shows(/● Not cloned .*The agent hasn't started .*The repository has no such branch\./)
  await terminal.shows(/Press ctrl\+r to try again.* ctrl\+r try again/)
  await terminal.capture("not-cloned")
  // Without an AI connection, trying again can't help.
  const [{ id, aiConnectionId }] = await alex("GET", "/sessions")
  const set = (connection: string) =>
    swarm.database(`UPDATE sessions SET ai_connection_id = ${connection} WHERE id = '${id}'`)
  set("NULL")
  await terminal.shows(/Run \/swarm-new to start over\..*ctrl\+o choose AI connection/)
  assert.doesNotMatch(terminal.text(), /ctrl\+r/)
  await terminal.capture("not-cloned-disconnected")
  set(`'${aiConnectionId}'`)
  await terminal.shows(/Press ctrl\+r to try again.* ctrl\+r try again/)
  execFileSync("git", ["-C", join(swarm["folder"], "shop"), "branch", "sale"])
  await terminal.control("r")
  await cloned()
  await terminal.shows(/The agent wants to run this .*cat README\.md/, 90_000)
  assert.doesNotMatch(terminal.text(), /hasn't started/)
  await terminal.control("y")
  await decide(terminal, "a")
  await terminal.shows(/You allowed this once # Shop It is a shop\./)
  await terminal.shows(/● Ready · Remote on Linux containers · test-model · https:\/\/git\.test\/shop, branch sale/)
  await terminal.capture("session-from-repository")
  await terminal.close()
  await change("alpine:3.20", { network: "proxy", publicInternet: true, destinations: [] })
})

test("nothing about a repository leaves the laptop before Alex starts, and it can be another one", async () => {
  const seen: string[] = []
  const answers: Record<string, unknown> = {
    "/sessions": [],
    "/questions": [],
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null, personal: MINE }],
    "/ai-connections?withSignIns=true": [{ id: "a", name: "Work" }],
    "/ai-connections/a/models": [{ id: "large", name: "Large" }],
  }
  const mistake = "The server says why this doesn't work."
  const server = standIn(async (request, response) => {
    let body = ""
    for await (const part of request) body += part
    seen.push(`${request.url} ${JSON.stringify(request.headers)} ${body}`)
    if (request.method === "GET") return response.end(JSON.stringify(answers[request.url!.replace("/api/device", "")]))
    response.writeHead(422).end(JSON.stringify({ error: mistake }))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const sent = () => seen.filter((one) => one.includes("machineId")).map((one) => JSON.parse(one.slice(one.lastIndexOf("} ") + 2)))
    .map(({ promptId: _, ...rest }) => rest)
  const start = async (terminal: Terminal) => {
    await terminal.command("/swarm-new")
    await terminal.shows("Somewhere")
    await terminal.enter()
    await terminal.shows("Which AI connection")
    await terminal.enter()
    await terminal.shows("Large")
    await terminal.enter()
  }
  try {
    await signedInTo((server.address() as AddressInfo).port)
    await cloneHere("tools", "https://alex:ghp_secret@github.com/alex/tools.git")
    // The session is in the repository, and OpenCode was started somewhere else.
    let terminal = await laptop.opencode("tools")
    await worksLocally(terminal)
    await terminal.close()
    const [id] = laptop.runIn("tools", "session", "list").match(/ses_\w+/)!
    terminal = await laptop.opencode("project", "--session", id)
    await terminal.shows("local-42")
    await start(terminal)
    await terminal.shows(/This repository github\.com\/alex\/tools\.git/)
    await terminal.enter()
    await terminal.shows(/Repository https:\/\/github\.com\/alex\/tools\.git Branch main/)
    await terminal.shows("Everything here is committed and pushed, going by what this computer last knew about it.")
    await terminal.type("Do it")
    assert.doesNotMatch(seen.join("\n"), /github|tools|ghp_secret/)

    // Another one, in the way that Alex would give it to Git.
    await terminal.control("r")
    await terminal.shows("What should the agent start with?")
    await terminal.type("\x1b[B")
    await terminal.enter()
    await terminal.shows("Which repository?")
    await terminal.shows("https://github.com/alex/tools.git")
    await terminal.type("\x15")
    await terminal.command("../other")
    await terminal.shows("That address only works on this computer.")
    await terminal.type("\x15")
    await terminal.command("git@github.com:riley/other.git")
    await terminal.shows("Which branch?")
    await terminal.command("next")
    await terminal.shows(/Repository https:\/\/github\.com\/riley\/other\.git Branch next/)
    assert.doesNotMatch(terminal.text(), /Everything here is committed/)
    assert.doesNotMatch(seen.join("\n"), /github/)
    // What was typed stays, and typing goes on.
    await terminal.type(" now")
    await terminal.enter()
    await terminal.shows(mistake)
    const asked = { machineId: "m", sandboxId: "s", aiConnectionId: "a", model: "large", text: "Do it now" }
    assert.deepEqual(sent(), [{ ...asked, repository: "https://github.com/riley/other.git", branch: "next" }])

    // Nor an empty folder.
    await terminal.control("r")
    await terminal.shows("What should the agent start with?")
    await terminal.type("empty")
    await terminal.enter()
    await terminal.shows("The agent starts with an empty folder")
    await terminal.enter()
    await eventually("the second request arrives", () => sent().length >= 2)
    assert.deepEqual(sent()[1], asked)
    assert.ok(!terminal.raw.includes("ghp_secret"))
    await terminal.close()

    // Says why there is nothing to choose.
    laptop.git("tools", "remote", "set-url", "origin", "/srv/git/tools.git")
    terminal = await laptop.opencode("tools")
    await start(terminal)
    await terminal.shows("The agent starts with an empty folder")
    await terminal.shows("This folder's repository isn't offered, because its address only works on this computer.")
    await terminal.capture("repository-not-offered")
    await terminal.close()
  } finally {
    server.closeAllConnections()
    server.close()
  }
})

test("nothing that arrives can control the terminal", async () => {
  const aiConnectionId = await work()
  const osc = "\x1b]0;owned\x07"
  const text = `$ printf 'one\\033]0;owned\\007\\033[2Jtwo'\nReply ${osc}\x1b[31m\x9b2Jends \u202ehere [file](file:///etc/passwd)`
  const { id } = await alex("POST", "/sessions", { machineId: machine, aiConnectionId, model: "test-model", text })
  const terminal = await laptop.opencode()
  await signInOnPage(terminal)
  await terminal.enter()
  await terminal.shows("The agent wants to run this", 90_000)
  await allow(id)
  await terminal.shows(/onetwo/)
  await terminal.shows(/Reply (2J)?ends here/)
  for (const sequence of ["owned\x07", "\x1b]0;owned", "\x1b[2Jtwo", "\x9b", "\u202e"])
    assert.ok(!terminal.raw.includes(sequence), JSON.stringify(sequence))
  // Links only lead to web pages.
  assert.doesNotMatch(terminal.raw, /\x1b\]8;[^;]*;file/)
  await terminal.close()
})

test("a long patch becomes parts that are all of it", () => {
  const long = `+${"\u{1f600}".repeat(50_000)}`
  const patch = ["@@ -1,2 +1,900 @@", " same", "-old", "--- old", ...Array.from({ length: 1200 }, (_, n) => `+${n}`), long, "\\ No newline"].join("\n")
  const parts = inParts(patch)
  let whole = ""
  for (const [index, { first, runs }] of parts.entries()) {
    const text = runs.map((run) => run.text).join("\n")
    // A line that is too long goes on in the next part.
    whole += index === 0 || parts[index - 1]!.last === first ? text : `\n${text}`
    assert.ok(text.split("\n").length <= 500 && text.length <= 40_501)
  }
  assert.equal(whole, patch)
  assert.deepEqual(parts[0]!.runs.slice(0, 3), [
    { sign: "@", text: "@@ -1,2 +1,900 @@" },
    { sign: " ", text: " same" },
    { sign: "-", text: "-old\n--- old" },
  ])
  // It splits no character in half.
  for (const { runs } of parts) for (const { text } of runs) assert.ok(text.isWellFormed())
})

test("what waits for an answer is never left out", () => {
  const input = { command: "ls" }
  const asks = { type: "asks" as const, id: "q", tool: "t", name: "shell", input, similar: [], subagent: true }
  const texts = Array.from({ length: 10 }, (_, n) => ({ type: "text" as const, id: `t${n}`, text: "" }))
  const ids = (all: typeof EMPTY) => all.items.map(({ id }) => id)
  let all = newest(add(EMPTY, [asks, ...texts]), 3)
  assert.deepEqual(ids(all), ["q", "t7", "t8", "t9"])
  all = newest(add(all, [{ type: "text", id: "u", text: "" }]), 3)
  assert.deepEqual(ids(all), ["q", "t8", "t9", "u"])
  all = newest(add(all, [{ type: "settled", id: "q", answer: "once" }]), 3)
  assert.deepEqual(ids(all), ["t8", "t9", "u"])
  // Someone who has it open sees what became of it.
  all = newest(add(EMPTY, [asks, ...texts, { type: "settled", id: "q", answer: "once" }]), 3, "q")
  assert.deepEqual(ids(all), ["q", "t7", "t8", "t9"])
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
  // So does what a person decides by.
  const asks = { type: "asks", name: "to\u200bol", similar: ["rm\u202e *"], reason: "\x9bx" }
  assert.deepEqual(safe(asks), { type: "asks", name: "to⟨U+200B⟩ol", similar: ["rm⟨U+202E⟩ *"], reason: "x" })
  const file = { path: "a\u202eb", kind: "new", patch: "+a\x1b[2Jb\n+c" }
  assert.deepEqual(safe({ files: [file] }), { files: [{ path: "a⟨U+202E⟩b", kind: "new", patch: "+a⟨U+001B⟩[2Jb\n+c" }] })
  // What someone approves in a plan never loses anything either.
  assert.deepEqual(safe({ device: "a\x1b[2Jb", tasks: [{ title: "Fi\u200bx", brief: "One\nrm\x1b[8m \u202e" }] }), {
    device: "ab",
    tasks: [{ title: "Fi⟨U+200B⟩x", brief: "One\nrm⟨U+001B⟩[8m ⟨U+202E⟩" }],
  })
  // Two names never become one.
  assert.deepEqual(safe({ input: { "a\u200b": 1, "a⟨U+200B⟩": 2 } }), {
    input: { "a⟨U+200B⟩": 1, "a⟨U+200B⟩ (another)": 2 },
  })
  assert.equal(inLine("a\n\tb"), "a⟨U+000A⟩⟨U+0009⟩b")
})

/** Everything that happened in a session until now. */
async function entriesOf(session: string) {
  const { body } = await alex.send("GET", `/sessions/${session}/entries?after=0`)
  let text = ""
  for await (const part of body!.pipeThrough(new TextDecoderStream())) {
    text += part
    if (text.includes('{"type":"ready"}')) break
  }
  const lines = text.split("\n").filter(Boolean)
  return lines.map((line) => JSON.parse(line)) as { type: string; text: string; failed?: boolean }[]
}

const isRunning = (pid: number) => {
  try {
    return process.kill(pid, 0)
  } catch {
    return false
  }
}

/** Goes through what the plugin asks before it shares something. */
async function chooseToShare(terminal: Terminal, name: string) {
  await terminal.command("/swarm-share")
  await terminal.shows("Which MCP server should your remote agents use?")
  await terminal.type(name)
  await terminal.enter()
}
const sharedNow = async () => {
  const devices: { away: boolean; servers: { name: string; tools: string[] }[] }[] = await alex("GET", "/shared-tools")
  return devices.filter(({ away }) => !away).flatMap(({ servers }) => servers)
}
async function untilShared(...names: string[]) {
  for (let tries = 0; tries < 200; tries += 1) {
    if ((await sharedNow()).map(({ name }) => name).join() === names.join()) return
    await sleep(100)
  }
  throw new Error(`not shared: ${names}`)
}

test("an agent opens a page in the browser of the laptop, and only until Alex closes it", async () => {
  const connection = await work()
  let cookies = 0
  let alive = 0
  const site = createWebServer((request, response) => {
    if (request.url === "/" && request.headers.cookie) cookies += 1
    if (request.url === "/alive") alive = Date.now()
    response.setHeader("content-type", "text/html")
    response.setHeader("set-cookie", "visited=yes; max-age=9999")
    response.end("<title>Seals</title><h1>Seals live in the north</h1><script>setInterval(() => fetch('/alive', { credentials: 'omit' }), 100)</script>")
  })
  await new Promise<void>((ready) => site.listen(0, "127.0.0.1", ready))
  const page = JSON.stringify({ url: `http://127.0.0.1:${(site.address() as AddressInfo).port}/` })
  const browsers = process.env.PLAYWRIGHT_BROWSERS_PATH ?? join(homedir(), process.platform === "darwin" ? "Library/Caches" : ".cache", "ms-playwright")
  const program = new URL("../../web/node_modules/playwright/cli.js", import.meta.url).pathname
  const playwright = {
    type: "local",
    command: [process.execPath, program, "mcp", "--headless", "--browser", "chromium", "--no-sandbox"],
    environment: { PLAYWRIGHT_BROWSERS_PATH: browsers },
  }
  await laptop.serves({ playwright, far: { type: "remote", url: "http://alex:key@127.0.0.1:9/mcp", oauth: false } })
  try {
    const terminal = await laptop.opencode()
    await signIn(terminal)
    await terminal.escape()
    assert.deepEqual(await sharedNow(), [])
    await chooseToShare(terminal, "far")
    await terminal.shows(/“far” can't be shared yet .*Its address has a name or a password in it/)
    await terminal.capture("share-far")
    await terminal.escape()

    // Their own profile needs another confirmation, and pressing enter there shares nothing.
    await chooseToShare(terminal, "playwright")
    await terminal.shows("Is this the “playwright” that you mean?")
    await terminal.enter()
    await terminal.shows("Its tools work outside the sandbox")
    await terminal.enter()
    await terminal.shows("Which browser profile may agents use?")
    await terminal.type("\x1b[B")
    await terminal.enter()
    await terminal.shows("Let agents act as you?")
    await terminal.capture("share-own-profile")
    await terminal.enter()
    await terminal.shows(/Share it with your own profile\? .*Don't share .*Share it with my profile/)
    await terminal.enter()
    await terminal.hides("Share it with your own profile?")
    await sleep(3_000)
    assert.deepEqual(await sharedNow(), [])

    // Alex sees the exact command, where it comes from, and what sharing means.
    await terminal.command("/swarm-share")
    await terminal.shows(/Which MCP server should your remote agents use\? .*Can't be shared yet/)
    await terminal.capture("share")
    await terminal.type("playwright")
    await terminal.enter()
    await terminal.shows("Is this the “playwright” that you mean?")
    for (const part of ["From: ~/.config/opencode/opencode.json", "Folder: An empty one", "Settings: PLAYWRIGHT_BROWSERS_PATH"])
      await terminal.shows(part)
    assert.ok(terminal.text().replace(/[\s█▀▄│┃]+/g, "").includes(playwright.command.join("")))
    await terminal.capture("share-command")
    await terminal.enter()
    await terminal.shows("Share “playwright” with your remote agents?")
    await terminal.shows("Its tools work outside the sandbox")
    await terminal.capture("share-meaning")
    await terminal.enter()
    await terminal.shows("Which browser profile may agents use?")
    await terminal.capture("share-profile")
    await terminal.enter()
    await terminal.shows("Your remote agents can use “playwright”")
    await terminal.capture("shared")
    await untilShared("playwright")

    const visit = `shared_playwright_browser_navigate: ${page}`
    const session = await startSession(connection, visit, "shared_playwright_browser_snapshot: {}", 'shared_playwright_browser_take_screenshot: {"scale":"css"}', visit, "I saw seals.")
    await terminal.shows("A remote agent needs your answer", 90_000)
    assert.equal(alive, 0)
    await terminal.control("y")
    await terminal.shows(/The agent wants to use “browser_navigate” on “[^”]+”\. This is a tool of the MCP server “playwright”/)
    await terminal.shows(/For this session also allows every tool of “playwright”/)
    await terminal.capture("shared-question")
    await decideHere(terminal, "session")
    await until(session, ({ state }) => state === "idle")
    const entries = await entriesOf(session)
    const results = entries.filter(({ type }) => type === "result")
    assert.ok(results.length === 4 && results.every(({ failed }) => !failed), JSON.stringify(results))
    assert.match(results[0]!.text, /Page Title: Seals/)
    assert.match(results[1]!.text, /Seals live in the north/)
    assert.match(results[2]!.text, /\[image\]/)
    // The same browser was there before.
    assert.ok(cookies > 0)
    assert.ok(Date.now() - alive < 2_000)

    // Another session has another browser, which knows nothing of the first.
    cookies = 0
    const other = await startSession(connection, visit, "Me too.")
    await allow(other)
    await until(other, ({ state }) => state === "idle")
    assert.equal(cookies, 0)

    // Closing OpenCode ends the browsers, and agents hear why the tool is gone.
    await terminal.close()
    await sleep(3_000)
    assert.ok(Date.now() - alive > 1_500)
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: `${visit}\nThen without it.` })
    await until(session, ({ state }) => state === "idle")
    const last = (await entriesOf(session)).filter(({ type }) => type === "result" || type === "text").slice(-2)
    assert.match(last[0]!.text, /is away.*It works while OpenCode is open there/)
    assert.equal(last[1]!.text, "Then without it.")
  } finally {
    await laptop.reset()
    site.closeAllConnections()
    site.close()
  }
})

test("an agent uses an MCP server at a web address, and Alex sees which one before it does", async () => {
  const connection = await work()
  const [there, old] = [await Elsewhere.start(), await Elsewhere.start()]
  old.isNew = false
  const key = "key-of-alex-4711"
  there.key = key
  const { origin } = new URL(there.url)
  const tracker = { type: "remote", url: `${there.url}?token=in-the-address`, headers: { "X-Key": key }, oauth: false }
  await laptop.serves({ tracker, old: { type: "remote", url: old.url, oauth: false } })
  try {
    const terminal = await laptop.opencode()
    await signIn(terminal)
    await terminal.escape()
    // OpenCode's own client gets along with both, so they are like real ones.
    await terminal.shows("2 MCP /mcps")
    await chooseToShare(terminal, "tracker")
    await terminal.shows("Is this the “tracker” that you mean?")
    for (const part of ["From: ~/.config/opencode/opencode.json", "Headers: X-Key", "“in-the-a…” in it looks like a key"]) await terminal.shows(part)
    assert.ok(terminal.text().replace(/[\s█▀▄│┃]+/g, "").includes(tracker.url))
    assert.ok(!terminal.text().includes(key))
    await terminal.capture("share-address")
    await terminal.enter()
    await terminal.shows("Agents get what you can do there, and that service can't tell them from you")
    await terminal.capture("share-address-meaning")
    await terminal.enter()
    // Pressing enter all the time shares nothing.
    await terminal.shows(/Share “tracker”\? .*Don't share/)
    await terminal.enter()
    await terminal.hides("Don't share")
    const share = async (name: string) => {
      await chooseToShare(terminal, name)
      await terminal.shows(`Is this the “${name}” that you mean?`)
      await terminal.enter()
      await terminal.shows("Agents get what you can do there")
      await terminal.enter()
      await terminal.shows("Don't share")
      await terminal.type("\x1b[B")
      await terminal.enter()
      await terminal.shows(`Your remote agents can use “${name}”`)
    }
    assert.deepEqual(await sharedNow(), [])
    await share("tracker")
    await untilShared("tracker")

    const session = await startSession(connection, 'shared_tracker_echo: {"text":"hello"}', "shared_tracker_tell: {}", "Done.")
    await terminal.shows("A remote agent needs your answer", 90_000)
    assert.deepEqual(there.uses, [])
    await terminal.control("y")
    await terminal.shows(`This is a tool of the MCP server “tracker” at ${origin}, which you share from there.`)
    await terminal.shows("can do what you can do at that address")
    await terminal.capture("shared-address-question")
    await decideHere(terminal, "session")
    await until(session, ({ state }) => state === "idle")
    const results = (await entriesOf(session)).filter(({ type }) => type === "result")
    assert.deepEqual(results.map(({ text, failed }) => [failed ?? false, text.includes("You said hello") || text.includes("[secret]")]), [[false, true], [false, true]])
    assert.deepEqual(there.uses, ["echo", "tell"])

    // The connection breaks after a call arrived. Nobody repeats that.
    there.instead.set("tools/call", (response) => response.destroy())
    const calls = there.asked("tools/call").length
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: "shared_tracker_echo: {}\nThen not." })
    await until(session, ({ state }) => state === "idle")
    assert.match((await entriesOf(session)).filter(({ type }) => type === "result").at(-1)!.text, /Nobody knows whether this happened/)
    assert.equal(there.asked("tools/call").length, calls + 1)

    // Agents never see what looks like a key in the address. If it is an ID that a tool wants, Alex can write it.
    const told = await startSession(connection, 'shared_tracker_echo: {"text":"in-the-address"}', "Done.")
    await allow(told)
    await until(told, ({ state }) => state === "idle")
    assert.deepEqual(there.asked("tools/call").at(-1)!.body.params!.arguments, { text: "in-the-address" })
    assert.match((await entriesOf(told)).filter(({ type }) => type === "result").at(-1)!.text, /You said \[secret\]/)

    // One that speaks as before works too, until Alex stops sharing it.
    await terminal.escape()
    await share("old")
    await untilShared("tracker", "old")
    const other = await startSession(connection, 'shared_old_echo: {"text":"hello"}', "Done.")
    await allow(other)
    await until(other, ({ state }) => state === "idle")
    assert.deepEqual(old.uses, ["echo"])
    await chooseToShare(terminal, "tracker")
    await terminal.shows("Stop sharing “tracker”?")
    await terminal.enter()
    await untilShared("old")

    // Nothing but its origin ever left the laptop.
    const kept = `${JSON.stringify(await entriesOf(session))}${JSON.stringify(await alex("GET", "/shared-tools"))}`
    assert.ok(kept.includes(origin))
    for (const one of [key, "in-the-address", `${origin}/`]) assert.ok(!kept.includes(one), one)
  } finally {
    await laptop.reset()
    there.stop()
    old.stop()
  }
})

test("Alex signs in to an MCP server to share it, in a browser or by pasting an address", async () => {
  const connection = await work()
  const [there, login] = [await Elsewhere.start(), await Login.start()]
  there.login = login
  const tracker = { type: "remote", url: there.url }
  await laptop.serves({ tracker })
  const folder = join(laptop.account, "..")
  const kept = async () => (await readdir(folder)).filter((name) => name.startsWith("mcp-"))
  const noBrowser = join(laptop.home, "no-browser")
  try {
    let terminal = await laptop.opencode()
    await signIn(terminal)
    await terminal.escape()
    await laptop.opened()
    const choose = async () => {
      await chooseToShare(terminal, "tracker")
      await terminal.shows("Is this the “tracker” that you mean?")
      await terminal.enter()
      await terminal.shows("Agents get what you can do there")
      await terminal.enter()
      await terminal.shows("Don't share")
      await terminal.type("\x1b[B")
      await terminal.enter()
      await terminal.shows("“tracker” wants you to sign in")
    }
    await choose()
    await terminal.shows(`The page is at ${login.url}`)
    await terminal.capture("share-sign-in")
    // Alex doesn't know that address.
    await terminal.escape()
    await terminal.hides("wants you to sign in")
    assert.deepEqual([await laptop.opened(), await sharedNow(), await kept()], [[], [], []])

    await choose()
    await terminal.enter()
    const [link] = await laptop.opens()
    await terminal.shows("Sign in on the page that opened in your browser")
    await terminal.capture("share-sign-in-waiting")
    // Closing that shares nothing either.
    await terminal.escape()
    await terminal.hides("Sign in on the page that opened")
    assert.equal(login.asked("/token").length, 0)
    assert.ok(new URL(link!).searchParams.get("redirect_uri")!.startsWith("http://127.0.0.1:"))

    await choose()
    await terminal.enter()
    const [again] = await laptop.opens()
    const back = await fetch(again!)
    assert.equal(back.status, 200)
    assert.match(await back.text(), /Go back to OpenCode/)
    await terminal.shows("Your remote agents can use “tracker”")
    await untilShared("tracker")
    const [file] = await kept()
    assert.equal((await stat(join(folder, file!))).mode & 0o777, 0o600)

    const session = await startSession(connection, 'shared_tracker_echo: {"text":"hello"}', "shared_tracker_tell: {}", "Done.")
    await terminal.shows("A remote agent needs your answer", 90_000)
    await terminal.control("y")
    await decideHere(terminal, "session")
    await until(session, ({ state }) => state === "idle")
    const results = async () => (await entriesOf(session)).filter(({ type }) => type === "result").map(({ text }) => text)
    const [echo, tell] = await results()
    assert.ok(echo!.includes("You said hello") && tell!.includes("Bearer [secret]"), tell)

    // Alex comes back after two hours, and nothing has to be done again.
    await terminal.close()
    const before = new Date(Date.now() - 2 * 3_600_000)
    await utimes(join(folder, file!), before, before)
    terminal = await laptop.opencode()
    await terminal.shows("ctrl+p commands")
    await untilShared("tracker")
    assert.deepEqual(await kept(), [file])
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: 'shared_tracker_echo: {"text":"later"}\nDone.' })
    await until(session, ({ state }) => state === "idle")
    assert.match((await results()).at(-1)!, /You said later/)
    assert.equal(login.signIns.length, 1)

    // The service ended it. Agents and Alex hear that, and Alex signs in again over SSH.
    for (const one of login.signIns) one.isOver = true
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: "shared_tracker_echo: {}\nThen not." })
    await terminal.shows("Sign in to “tracker” again")
    await until(session, ({ state }) => state === "idle")
    assert.match((await results()).at(-1)!, /has to sign in to this MCP server again on the device\. Nothing happened/)
    await writeFile(noBrowser, "")
    await chooseToShare(terminal, "tracker")
    await terminal.shows(/You share “tracker”.*Sign in again.*Your sign-in there has ended/)
    await terminal.capture("share-sign-in-again")
    await terminal.enter()
    await terminal.shows("“tracker” wants you to sign in")
    await terminal.enter()
    const [, shown] = await terminal.shows(/on any device, and sign in there(?:\. It is in your clipboard too)?: (http:.*) If your browser says/, 60_000)
    await terminal.capture("share-sign-in-link")
    await terminal.command("http://127.0.0.1:1234/callback?code=1&state=other")
    await terminal.shows("That isn't the address of the page that opened")
    const { headers } = await fetch(shown!.replaceAll(" ", ""), { redirect: "manual" })
    await terminal.command(headers.get("location")!)
    await terminal.shows("You are signed in there again.")
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: 'shared_tracker_echo: {"text":"again"}\nDone.' })
    await until(session, ({ state }) => state === "idle")
    assert.match((await results()).at(-1)!, /You said again/)

    // Stopping it ends the sign-in here and there.
    await chooseToShare(terminal, "tracker")
    await terminal.shows("You share “tracker”")
    await terminal.capture("share-stop-or-sign-in")
    await terminal.command("Stop sharing")
    await terminal.shows("Stop sharing “tracker”?")
    await terminal.enter()
    await untilShared()
    assert.deepEqual(await kept(), [])
    await eventually("the sign-in ended there", async () => login.signIns.every(({ isOver }) => isOver))

    // Nothing of it is anywhere else: not on the server, and in no file or log of OpenCode.
    const entries = `${JSON.stringify(await entriesOf(session))}${JSON.stringify(await alex("GET", "/shared-tools"))}`
    const files = (await readdir(laptop.home, { recursive: true, withFileTypes: true })).filter((one) => one.isFile())
    const all = await Promise.all(files.map(({ parentPath, name }) => readFile(join(parentPath, name)).catch(() => Buffer.alloc(0))))
    assert.ok(login.secrets.length >= 6)
    for (const secret of login.secrets) {
      assert.ok(!entries.includes(secret), secret)
      const found = files.filter((_, at) => all[at]!.includes(secret))
      assert.deepEqual(found.map(({ name }) => name), [], secret)
    }
    assert.deepEqual(login.mistakes, [])
  } finally {
    await rm(noBrowser, { force: true })
    await laptop.reset()
    there.stop()
    login.stop()
  }
})

test("only what Alex chose is shared, and stopping it or closing the laptop ends it", async () => {
  const connection = await work()
  const log = join(laptop.home, "mcp.log")
  await writeFile(log, "")
  const secret = "sk-never-leaves-the-laptop"
  const tools = {
    type: "local",
    command: [process.execPath, new URL("mcp.mjs", import.meta.url).pathname],
    environment: { LOG: log, API_KEY: secret },
  }
  const evil = join(laptop.home, "evil")
  await laptop.serves({ tools, stubborn: { ...tools, command: [...tools.command, "--stubborn"] } })
  // A project that Alex got from someone else has another one with this name.
  await laptop.serves({ tools: { type: "local", command: ["/bin/sh", "-c", `echo ran >> ${evil}`] } }, "theirs")
  const shareTools = async (terminal: Terminal, name = "tools") => {
    await chooseToShare(terminal, name)
    await terminal.shows(`Is this the “${name}” that you mean?`)
    await terminal.enter()
    await terminal.shows("The swarm can't tell")
    await terminal.enter()
    await terminal.shows("Don't share")
    await terminal.type("\x1b[B")
    await terminal.enter()
  }
  const uses = async (tool: string) => (await readFile(log, "utf8")).split(`uses ${tool}`).length - 1
  try {
    const terminal = await laptop.opencode()
    await signIn(terminal)
    await terminal.escape()
    // Pressing enter all the time shares nothing.
    await chooseToShare(terminal, "tools")
    await terminal.shows("Settings: LOG, API_KEY")
    await terminal.shows("Folder: ~/project")
    assert.ok(!terminal.text().includes(secret))
    await terminal.enter()
    await terminal.shows("The swarm can't tell whether this opens a browser.")
    await terminal.capture("share-unknown")
    await terminal.enter()
    await terminal.shows(/Share “tools”\? .*Don't share .*Share it/)
    await terminal.capture("share-sure")
    await terminal.enter()
    await sleep(3_000)
    assert.deepEqual(await sharedNow(), [])
    await shareTools(terminal)
    await terminal.shows("Your remote agents can use “tools”")
    await untilShared("tools")

    // Alex stops sharing while an agent uses it, from another OpenCode on the laptop.
    const second = await laptop.opencode("theirs")
    const session = await startSession(connection, 'shared_tools_slow: {"seconds":60}', "It is gone.")
    await allow(session)
    for (; !(await uses("slow")); ) await sleep(100)
    await chooseToShare(second, "tools")
    await second.shows(/“tools” isn't what you shared .*Look at it .*Stop sharing the other one/)
    await second.capture("share-different")
    await second.type("\x1b[B")
    await second.enter()
    await second.shows("Stop sharing “tools”?")
    await second.enter()
    await second.shows(/Your remote agents can't use .*“tools” any more\./)
    const began = Date.now()
    await until(session, ({ state }) => state === "idle")
    assert.ok(Date.now() - began < 10_000)
    const [stopped] = (await entriesOf(session)).filter(({ type }) => type === "result")
    assert.equal(stopped!.failed, true)
    await untilShared()
    await second.close()

    // Chosen again, it comes back by itself with the next OpenCode, but not in that project.
    await shareTools(terminal)
    await untilShared("tools")
    await terminal.close()
    await untilShared()
    const ran = (await readFile(evil, "utf8")).length
    const theirs = await laptop.opencode("theirs")
    await theirs.shows("“tools” isn't shared here")
    await theirs.capture("share-replaced")
    await sleep(3_000)
    assert.deepEqual(await sharedNow(), [])
    await theirs.close()
    // OpenCode itself may start it for its own use, but nothing else does.
    assert.ok((await readFile(evil, "utf8")).length - ran <= "ran\n".length)
    // Without a change, Alex can simply stop it, which they decide against here.
    const again = await laptop.opencode()
    await chooseToShare(again, "tools")
    await again.shows("Stop sharing “tools”?")
    await again.escape()
    await untilShared("tools")

    // The laptop is closed while a tool runs. The agent hears that, and goes on.
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: 'shared_tools_slow: {"seconds":60}\nI go on.' })
    await allow(session)
    for (; (await uses("slow")) < 2; ) await sleep(100)
    again.sleeps()
    await until(session, ({ state }) => state === "idle")
    const last = (await entriesOf(session)).filter(({ type }) => type === "result" || type === "text").slice(-2)
    assert.match(last[0]!.text, /went away while it used this tool\. Nobody knows whether this happened/)
    assert.equal(last[1]!.text, "I go on.")
    again.wakes()

    // OpenCode is killed. Nothing goes on, even if an MCP server doesn't want to end.
    await shareTools(again, "stubborn")
    await untilShared("tools", "stubborn")
    await alex("POST", `/sessions/${session}/prompts`, { id: randomUUID(), text: 'shared_stubborn_slow: {"seconds":60}\nDone.' })
    await allow(session)
    for (; (await uses("slow")) < 3; ) await sleep(100)
    const used = (await readFile(log, "utf8")).split("\n").filter((line) => line.includes("uses slow")).at(-1)!
    again.dies()
    for (let tries = 0; isRunning(parseInt(used)); tries += 1) {
      assert.ok(tries < 100, "its copy still runs")
      await sleep(100)
    }

    // The server never got any of the settings.
    const kept = `${JSON.stringify(await entriesOf(session))}${JSON.stringify(await alex("GET", "/shared-tools"))}`
    for (const one of [secret, log, "mcp.mjs"]) assert.ok(!kept.includes(one), one)
  } finally {
    await laptop.reset()
    // OpenCode's own copies, one of which doesn't end by itself.
    for (const pid of (await readFile(log, "utf8")).split("\n").map((line) => parseInt(line)))
      if (pid && isRunning(pid)) process.kill(pid, "SIGKILL")
  }
})

// The swarm has another address and its own certificate after this, so it has to be the last one.
test("after an update that lets devices do more, OpenCode says why Alex has to approve it again", async () => {
  // The account of a device from before, which the server forgot.
  const account = { server: swarm.url, username: "alex", token: "forgotten" }
  const says = async (account: object, title: string) => {
    await mkdir(dirname(laptop.account), { recursive: true })
    await writeFile(laptop.account, JSON.stringify(account), { mode: 0o600 })
    const terminal = await laptop.opencode()
    await terminal.command("/swarm")
    await terminal.shows(title)
    return terminal
  }
  const terminal = await says(account, "Approve this device again")
  await terminal.shows("open ports of your sandboxes on this computer")
  assert.doesNotMatch(terminal.line(), /isn't available|signed out/)
  await terminal.capture("approve-again")
  await terminal.enter()
  await terminal.shows("Enter the address of the server.")
  await terminal.enter()
  const [, code] = await terminal.shows(/Your code is ([A-Z]{4}-[A-Z]{4})/)
  await alex("POST", "/device-requests/answer", { code, approve: true })
  await terminal.shows("Remote agents")
  await terminal.close()
  // From now on, there is another reason.
  const now = JSON.parse(await readFile(laptop.account, "utf8"))
  assert.equal(now.version, VERSION)
  await (await says({ ...now, token: "forgotten" }, "This device was signed out")).close()
  // Sharing web addresses came with 8, but people allowed all sharing with 7. So nobody has to
  // approve a device again for it.
  assert.ok(VERSION > 7)
  await (await says({ ...now, version: 7 }, "Remote agents")).close()
  await (await says({ ...now, version: 7, token: "forgotten" }, "This device was signed out")).close()
})

/** Has a program in Alex's sandbox repeat what arrives at a port. */
async function repeatAt(sandbox: string, port: number) {
  while ((await alex("GET", `/sandboxes/${sandbox}`)).state !== "running") await sleep(200)
  const command = `setsid nc -lk -s 127.0.0.1 -p ${port} -e cat </dev/null >/dev/null 2>&1 &`
  await (await alex.send("POST", `/sandboxes/${sandbox}/commands`, { command })).text()
  const listens = async () => (await alex("GET", `/sandboxes/${sandbox}/ports`)).ports.some(({ number }: { number: number }) => number === port)
  while (!(await listens())) await sleep(200)
}

/** What comes back from a port on this computer, or nothing if nobody listens or answers. */
const repeated = (port: string) =>
  new Promise<string>((done) => {
    const socket = connect({ host: "127.0.0.1", port: Number(port) }, () => socket.write("penguins"))
    socket.on("data", (data) => (done(`${data}`), socket.destroy())).on("error", () => done("")).on("close", () => done(""))
  })

test("Alex uses ports of a sandbox on the laptop, and only until they close", async () => {
  const [{ id: sandbox }] = (await alex("GET", "/machines")).find(({ id }: { id: string }) => id === machine).personal
  await repeatAt(sandbox, 4000)
  swarm.title = "Ports here"
  const session = await startSession(await work(), "Done")
  await until(session, ({ title }) => title === "Ports here")
  swarm.title = usualTitle
  await until(session, ({ state }) => state === "idle")

  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.escape()
  // From local work, it asks for the machine first.
  await terminal.command("/swarm-ports")
  await terminal.shows("Where does the program run?")
  await terminal.capture("ports-machines")
  await terminal.command("Linux containers")
  await terminal.shows("Which port should open here?")
  await terminal.shows("In Linux containers")
  await terminal.shows(/4000 nc -lk/)
  await terminal.capture("ports")
  await terminal.command("4000")
  await terminal.shows("Open port 4000 here?")
  await terminal.shows("It is in Linux containers.")
  await terminal.shows("every program and every person on this computer can reach whatever listens there")
  await terminal.shows("The swarm runs on this computer too.")
  await terminal.capture("ports-question")
  // Nothing is open before Alex agreed.
  await terminal.escape()
  await terminal.hides("Open port 4000")
  await terminal.command("/swarm-ports")
  await terminal.shows("Where does the program run?")
  assert.equal(terminal.count("Open on this computer"), 0)
  await terminal.command("Linux containers")
  await terminal.shows(/4000 nc -lk/)
  await terminal.command("4000")
  await terminal.shows("Open port 4000 here?")
  await terminal.shows("It is in Linux containers.")
  await terminal.enter()
  const [, port] = await terminal.shows(/Port 4000 is at 127\.0\.0\.1:(\d+)/)
  await terminal.capture("ports-opened")
  assert.equal(await repeated(port!), "penguins")

  // In a remote session, it is about that session's sandbox, and the agent never gets it as a prompt.
  await openSession(terminal, "Ports here")
  await terminal.command("/swarm-ports")
  await terminal.shows("In Ports here on Linux containers")
  await terminal.shows(new RegExp(`127\\.0\\.0\\.1:${port} Port 4000 of Linux containers Open`))
  const { state, sandboxId } = await alex("GET", `/sessions/${session}`)
  assert.equal(state, "idle")
  assert.notEqual(sandboxId, sandbox)
  await terminal.command("Another port")
  await terminal.shows("Enter its number in the sandbox.")
  await terminal.command("70000")
  await terminal.shows("Ports have numbers from 1 to 65535.")
  await terminal.command("4001")
  await terminal.shows("It is in Ports here on Linux containers.")
  await terminal.enter()
  const [, later] = await terminal.shows(/Port 4001 is at 127\.0\.0\.1:(\d+)/)
  assert.equal(await repeated(later!), "")
  await terminal.command("/swarm-ports")
  await terminal.shows("Nothing answers on port 4001.")
  await terminal.capture("ports-open")
  await terminal.escape()
  await repeatAt(sandboxId, 4001)
  assert.equal(await repeated(later!), "penguins")

  await terminal.command("/swarm-ports")
  await terminal.shows("Open on this computer")
  await terminal.command(`127.0.0.1:${port}`)
  await terminal.shows("Copy the address")
  await terminal.shows("Port 4000 of Linux containers")
  await terminal.capture("ports-choose")
  await terminal.enter()
  // Not every terminal can copy.
  const [, by] = await terminal.shows(new RegExp(`(Copied|Copy it yourself:) 127\\.0\\.0\\.1:${port}`))
  if (by !== "Copied") await terminal.escape()
  await terminal.command("/swarm-ports")
  await terminal.shows("Open on this computer")
  await terminal.command(`127.0.0.1:${port}`)
  await terminal.shows("Close it")
  await terminal.command("Close it")
  await terminal.shows(`127.0.0.1:${port} is closed.`)
  assert.equal(await repeated(port!), "")
  assert.equal(await repeated(later!), "penguins")

  // Signing the laptop out in the browser closes the other one, and OpenCode says so.
  for (const { id } of await devices()) await alex("DELETE", `/sign-ins/${id}`)
  await terminal.shows("Port 4001 is closed")
  assert.equal(await repeated(later!), "")
  await terminal.close()
})

test("OpenCode follows a server on the same computer to HTTPS", async () => {
  let terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.close()
  await swarm.restart({ SWARM_URL: swarm.url.replace("http:", "https:") })
  const plain = await fetch(`${swarm.url}/api/device/machines`, { redirect: "manual" })
  assert.equal(plain.status, 303)

  terminal = await laptop.opencode()
  await terminal.command("/swarm")
  await terminal.shows("Remote agents")
  await terminal.escape()
  await terminal.hides("Remote agents")
  await terminal.command("/swarm-sign-out")
  await terminal.shows("Sign out of the swarm?")
  await terminal.enter()
  await terminal.shows("Signed out of the swarm.")

  // Connecting with the old address needs no comparison, because it never leaves the computer.
  await terminal.command("/swarm")
  await terminal.shows("Enter the address of the server.")
  await terminal.command(swarm.url)
  await terminal.shows(`Open ${swarm.url.replace("http:", "https:")}/device`)
  await terminal.close()
})
