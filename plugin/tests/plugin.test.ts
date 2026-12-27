import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { mkdir, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises"
import { createServer as createWebServer } from "node:http"
import { type AddressInfo, createServer, type Socket } from "node:net"
import { dirname, join } from "node:path"
import { after, before, beforeEach, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { Swarm } from "../../web/tests/swarm.ts"
import { inParts } from "../src/changes.ts"
import { add, EMPTY, newest } from "../src/conversation.ts"
import { machines, parseAddress } from "../src/server.ts"
import { inLine, plain, safe } from "../src/text.ts"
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

/** One for all tests that don't need their own. */
let shared: Promise<string> | undefined
const work = () => (shared ??= connectAi(alex, "Work"))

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

beforeEach(async () => {
  await laptop.closeAll()
  await rm(dirname(laptop.account), { recursive: true, force: true })
  // A failed test may leave an agent that waits.
  for (const { id, state } of await alex("GET", "/sessions"))
    if (state !== "idle") await alex("POST", `/sessions/${id}/stop`)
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
    assert.equal(connections.length, 0, "OpenCode waited for the server")
    await worksLocally(terminal)
    // It asks whether an agent waits, and nobody hears that it can't.
    while (!connections.length) await sleep(100)
    await sleep(2_000)
    assert.equal(connections.length, 1)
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

  await work()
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

test("a question is noticed during local work, and only answered on purpose", async () => {
  const connection = await work()
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.escape()
  await worksLocally(terminal)
  await terminal.type("half a thou")
  await terminal.leave()

  const steps = Array.from({ length: 60 }, (_, n) => `echo step-${n} \u202e >> steps`)
  const session = await startSession(
    connection,
    `$ ${steps.join("⏎")}`,
    "$ mkdir -p x && touch x/one",
    "$ mkdir -p x && touch x/two",
    "$ rm -rf x",
    "@ $ uname # in-the-browser",
    "All done",
  )
  await terminal.shows(/A remote agent needs your answer: .* on Linux containers ctrl\+y to see it/, 90_000)
  await terminal.capture("notice")
  // These keys belong to what Alex types, and nothing takes them away.
  await terminal.type("ght asr")
  await terminal.shows("half a thought asr")
  // Longer than it takes to ask again.
  await sleep(6_000)
  await terminal.shows("half a thought asr")
  const { answered, state } = await look(session)
  assert.deepEqual([answered, state], [[], "asking"])
  // Once, however often the plugin asks.
  assert.equal(terminal.notifications().length, 1)
  assert.match(terminal.notifications()[0]!, /needs your answer$/)

  // All of it can be read before deciding, with what it hides.
  await terminal.control("y")
  await terminal.shows(/The agent wants to run this .*echo step-0 ⟨U\+202E⟩ >> steps/)
  await terminal.shows(/↓ \d+ more lines below/)
  assert.doesNotMatch(terminal.text(), /step-59/)
  await terminal.capture("approve-long")
  await terminal.end()
  await terminal.shows(/echo step-59 ⟨U\+202E⟩ >> steps .*For this session also allows anything like .*echo \*/)
  await terminal.shows("This is the end")
  await decide(terminal, "a")
  await terminal.shows("You allowed this once")

  // Allowing one doesn't answer the next, however long the key is held.
  await terminal.shows(/The agent wants to run this .*mkdir -p x && touch x\/one/)
  await terminal.type("aa")
  await terminal.shows(/ctrl\+s stop/)
  assert.equal((await look(session)).state, "asking")
  await terminal.type("\x7f\x7f")
  await terminal.control("y")
  await terminal.shows(/mkdir -p x && touch x\/one .*For this session also allows anything like .*mkdir \*/)
  await sleep(500)
  await terminal.capture("approve")
  await decide(terminal, "s")
  await terminal.shows("You allowed this for the session")

  // The similar one ran without asking. This one is refused with a reason.
  await terminal.shows(/The agent wants to run this .*rm -rf x/)
  await terminal.control("y")
  await decide(terminal, "r")
  await terminal.shows("The agent reads it and tries something else. Without one, it stops.")
  await terminal.type("I still need that folder")
  await terminal.capture("refuse")
  await terminal.enter()
  await terminal.shows("You refused this: I still need that folder")

  // Back in local work, where everything is as it was, the next one belongs to a helper.
  await terminal.escape()
  await terminal.shows(/half a thought asr/)
  await terminal.shows("A remote agent needs your answer: Checking the kernel on Linux containers", 60_000)
  await terminal.control("y")
  await terminal.shows(/A helper of the agent wants to run this .*uname # in-the-browser/)
  await decide(terminal, "r")
  await terminal.shows("Reason")
  await terminal.type("typing a reas")
  // Meanwhile it is answered in the browser. What Alex types next goes nowhere.
  await allow(session)
  await terminal.shows("You allowed this once esc conversation")
  assert.doesNotMatch(terminal.text(), /in-the-browser/)
  await terminal.command("on")
  await terminal.escape()
  await terminal.shows("All done")
  await terminal.shows(/You allowed this once .*uname # in-the-browser/)
  await terminal.shows(/● Ready/)
  await terminal.escape()
  await terminal.shows("half a thought asr")
  assert.doesNotMatch(terminal.text(), /needs your answer/)
  const { waiting } = await look(session)
  assert.deepEqual(waiting, [])

  // Answered in the browser before Alex looked.
  const other = await startSession(connection, "$ touch other", "Done")
  await terminal.shows("A remote agent needs your answer", 90_000)
  await allow(other)
  await terminal.hides("needs your answer")
  await terminal.command("")
  await terminal.close()
})

test("Alex stops an agent, corrects it and reads everything it changed", async () => {
  const connection = await work()
  const files = [
    "seq 1 30000 > numbers.txt",
    "head -c 90000 /dev/zero | tr '\\0' x > one-line.txt; echo END >> one-line.txt",
    "printf 'a\\033[2Jb\\n' > \"$(printf 'two\\nlines.txt')\"",
    "head -c 700000 /dev/zero > large.bin; touch empty.txt",
    "echo '*.log' > .gitignore; touch a.log b.log",
  ]
  const session = await startSession(connection, `$ ${files.join("; ")}; sleep 600`, "Never said")
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.enter()
  await terminal.shows("The agent wants to run this", 90_000)
  await terminal.control("y")
  await decide(terminal, "a")
  await terminal.shows(/● Working/)
  await terminal.command("Rather do this")
  await terminal.shows(/Rather do this .*Correct the agent while it works/)
  await terminal.control("s")
  await terminal.shows("Stopped")
  await terminal.shows("The agent stopped before it read this")
  await terminal.shows(/● Ready/)
  assert.doesNotMatch(terminal.text(), /ctrl\+s stop/)
  await terminal.capture("stopped")
  await terminal.command("Do it this way")
  await terminal.shows(/Do it this way .*Do it this way .*● Ready|● Ready .*Do it this way .*Do it this way/)
  assert.equal((await look(session)).state, "idle")

  await terminal.control("g")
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
  await terminal.shows(/Do it this way/)
  await terminal.close()
})

test("Alex goes on with another AI connection", async () => {
  const spare = await connectAi(alex, "Spare")
  const lost = await connectAi(alex, "Lost")
  const session = await startSession(lost, "$ sleep 600", "Never said")
  const terminal = await laptop.opencode()
  await signIn(terminal)
  await terminal.enter()
  await terminal.shows("The agent wants to run this", 90_000)
  await allow(session)
  await terminal.shows(/● Working/)
  await alex("DELETE", `/ai-connections/${lost}`)
  await terminal.shows(/● Stopped/)
  await terminal.shows("The AI connection of this session was disconnected")
  await terminal.capture("disconnected")
  await terminal.control("o")
  await terminal.shows("Which AI connection should it use?")
  await terminal.command("Spare")
  await terminal.shows("Model for Spare")
  await terminal.command("other-model")
  await terminal.shows("Ask for something else")
  await terminal.command("Going on")
  await terminal.shows(/Going on .*Going on .*● Ready|● Ready .*Going on .*Going on/)
  const { aiConnectionId, model } = await look(session)
  assert.deepEqual([aiConnectionId, model], [spare, "other-model"])
  await terminal.close()
})

test("asking in the background is light, silent and ends with the sign-in", async () => {
  const asked: number[] = []
  let status = 503
  let open = 0
  let most = 0
  const server = createWebServer(async (request, response) => {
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
    await sleep(6_000)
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
  // A helper may wait while the agent goes on, for longer than a test can.
  const late = "This was already answered, or the agent doesn't need an answer any more."
  const session = { id: "s", title: "Long work", machineName: "Somewhere", model: "m", state: "asking", stopping: false }
  const asks = { type: "asks", id: "q", tool: "none", name: "shell", subagent: true }
  const entries = [
    { type: "started" },
    { ...asks, input: { command: "the old one", timeout: 5 }, similar: ["the *", "two\nlines"] },
    ...Array.from({ length: 500 }, (_, n) => ({ type: "text", id: `t${n}`, text: `Part ${n}` })),
  ]
  const answers: unknown[] = []
  const server = createWebServer(async (request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (path === "/questions")
      return response.end(JSON.stringify([{ id: "q", sessionId: "s", title: "Long work", machineName: "Somewhere" }]))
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
    await terminal.shows("A remote agent needs your answer: Long work on Somewhere")
    await terminal.command("/swarm-answer")
    await terminal.shows(/A helper of the agent wants to run this .*the old one .*timeout .*5 .*the \* two⟨U\+000A⟩lines/)
    await sleep(500)
    await terminal.escape()
    await terminal.shows(/Part 499 .*A helper of the agent wants to run this .*the old one/)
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

test("only a deliberate answer counts, for the question on the screen", async () => {
  // Slow answers and two questions at once need a server that does it at the right moment.
  const session = { id: "s", title: "Two things", machineName: "Somewhere", model: "m", state: "asking", stopping: false }
  const asks = { type: "asks", tool: "none", name: "shell", similar: [], subagent: false }
  const long = Array.from({ length: 80 }, (_, n) => `line-${n}`).join("\n")
  const lines: ((entry: object) => void)[] = []
  let number = 0
  const answers: string[] = []
  let arrive = () => {}
  const server = createWebServer(async (request, response) => {
    const path = request.url!.replace("/api/device", "")
    if (path === "/questions")
      return response.end(
        JSON.stringify(["one", "two"].map((id) => ({ id, sessionId: "s", title: "Two things", machineName: "Somewhere" }))),
      )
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
    // Letting go over the notice after selecting text elsewhere doesn't open it.
    const notice = terminal.find("Remote agents wait")
    await terminal.mouse("press", { x: notice.x, y: notice.y - 5 })
    await terminal.mouse("drag", notice)
    await terminal.mouse("release", notice)
    await sleep(500)
    await terminal.shows("Remote agents wait for 2 answers")
    await terminal.mouse("press", notice)
    await terminal.mouse("release", notice)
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
  const change = (image: string, network: object) => {
    const sandboxes = { backend: "docker", image, cpuMillis: 1000, memoryMb: 256 }
    return alex("PATCH", `/hosts/${host}/machines/${machine}`, { sandboxes, network })
  }
  await change("swarm-test-git", { publicInternet: false, destinations: ["git.test"] })
  await work()
  const here = await cloneHere("shop", "git@git.test:shop", "sale")
  await writeFile(join(here, "README.md"), "# Our shop\n")
  laptop.git("shop", "commit", "-qam", "Rename it")
  await writeFile(join(here, "src/index.ts"), "started()\n")
  await writeFile(join(here, "notes.txt"), "")

  const terminal = await laptop.opencode("shop/src")
  await signIn(terminal)
  await terminal.type("n")
  await terminal.shows(/Linux containers Linux Online/)
  await terminal.enter()
  await terminal.shows("Which AI connection should it use? ")
  await terminal.enter()
  await terminal.shows("You can still type a model's name.")
  // Instead of the one from the last session, if an earlier test had one.
  await terminal.type("\x15")
  await terminal.command("test-model")
  await terminal.shows(/What should the agent start with\? .*This repository git\.test\/shop/)
  await terminal.shows(/Another repository or branch .*An empty sandbox/)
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
    for (; terminal.text().includes("● Cloning"); await sleep(200)) swarm.finishClone()
  }
  await terminal.shows(/● Cloning/, 60_000)
  await terminal.capture("cloning")
  await cloned()
  // Only the laptop still knows that branch.
  await terminal.shows(/● Not cloned .*The agent hasn't started .*The repository has no such branch\./)
  await terminal.shows(/Press ctrl\+r to try again.* ctrl\+r try again/)
  await terminal.capture("not-cloned")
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
  await change("alpine:3.20", { publicInternet: true, destinations: [] })
})

test("nothing about a repository leaves the laptop before Alex starts, and it can be another one", async () => {
  const seen: string[] = []
  const answers: Record<string, unknown> = {
    "/sessions": [],
    "/questions": [],
    "/machines": [{ id: "m", name: "Somewhere", system: "linux", state: "online", unavailable: null }],
    "/ai-connections": [{ id: "a", name: "Work" }],
    "/ai-connections/a/models": [{ id: "large", name: "Large" }],
  }
  const mistake = "The server says why this doesn't work."
  const server = createWebServer(async (request, response) => {
    let body = ""
    for await (const part of request) body += part
    seen.push(`${request.url} ${JSON.stringify(request.headers)} ${body}`)
    if (request.method === "GET") return response.end(JSON.stringify(answers[request.url!.replace("/api/device", "")]))
    response.writeHead(422).end(JSON.stringify({ error: mistake }))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const sent = () => seen.filter((one) => one.includes("machineId")).map((one) => JSON.parse(one.slice(one.lastIndexOf("} ") + 2)))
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
    const asked = { machineId: "m", aiConnectionId: "a", model: "large", text: "Do it now" }
    assert.deepEqual(sent(), [{ ...asked, repository: "https://github.com/riley/other.git", branch: "next" }])

    // Nor an empty sandbox.
    await terminal.control("r")
    await terminal.shows("What should the agent start with?")
    await terminal.type("empty")
    await terminal.enter()
    await terminal.shows("The agent starts with an empty sandbox")
    await terminal.enter()
    while (sent().length < 2) await sleep(50)
    assert.deepEqual(sent()[1], asked)
    assert.ok(!terminal.raw.includes("ghp_secret"))
    await terminal.close()

    // Says why there is nothing to choose.
    laptop.git("tools", "remote", "set-url", "origin", "/srv/git/tools.git")
    terminal = await laptop.opencode("tools")
    await start(terminal)
    await terminal.shows("The agent starts with an empty sandbox")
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
  await signIn(terminal)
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
  // Two names never become one.
  assert.deepEqual(safe({ input: { "a\u200b": 1, "a⟨U+200B⟩": 2 } }), {
    input: { "a⟨U+200B⟩": 1, "a⟨U+200B⟩ (another)": 2 },
  })
  assert.equal(inLine("a\n\tb"), "a⟨U+000A⟩⟨U+0009⟩b")
})
