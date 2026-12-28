import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { randomUUID } from "node:crypto"
import { mkdtemp, readdir, readFile, realpath, rm, stat, utimes, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test, type TestContext } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import type { Account } from "../src/account.ts"
import { allow, isAllowed, takeBack } from "../src/allowed.ts"
import { type Configured, keysIn, markOf, playwright, problemWith, secretsOf, type Web, without } from "../src/configured.ts"
import { Link } from "../src/link.ts"
import type { Tool } from "../src/mcp.ts"
import type { Order, Returned, SharedServer } from "../src/server.ts"
import { chatgptPlans, VERSION } from "../src/server.ts"
import { chooseShared } from "../src/share.ts"
import { accountOf, type Choice, type Kept, returnedBy, Sharing } from "../src/sharing.ts"
import { backTo, begin, clientFor, findSignIn, finish, linkTo } from "../src/oauth.ts"
import { timed } from "../src/signins.ts"
import { Elsewhere, json } from "./elsewhere.ts"
import { Login } from "./login.ts"

const PROGRAM = new URL("mcp.mjs", import.meta.url).pathname
const SECRET = "sk-very-secret"

async function until<T>(what: () => Promise<T | undefined | false> | T | undefined | false, patience = 15_000): Promise<T> {
  const end = Date.now() + patience
  for (;;) {
    const found = await what()
    if (found) return found
    if (Date.now() > end) throw new Error(`never happened: ${what}`)
    await sleep(25)
  }
}

const isRunning = (pid: number) => {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

/** A computer that shares, and the swarm's server as far as that needs it. */
async function place(context: TestContext, limits = {}, web?: Web, version = VERSION, signsIn = false) {
  const folder = await realpath(await mkdtemp(join(tmpdir(), "swarm-share-")))
  const log = join(folder, "log")
  await writeFile(log, "")
  const account: Account = { server: "", username: "alex", token: "token" }
  const local = { command: [process.execPath, PROGRAM, "--chatty"], environment: { LOG: log, API_KEY: SECRET }, cwd: undefined }
  const configured: Configured[] = [{ name: "tools", file: "opencode.json", is: web ?? local }]
  const told: string[] = []
  const signIns = join(folder, "sign-ins")

  const shared: SharedServer[][] = []
  const waiting: { calls: Order[]; cancel: string[] } = { calls: [], cancel: [] }
  const returned = new Map<string, Returned>()
  /** Everything that ever arrived. */
  let heard = ""
  let running: string[] = []
  let away = false
  const server = createServer(async (request, response) => {
    if (away) return request.socket.destroy()
    response.setHeader("swarm-device-version", version)
    let text = ""
    for await (const part of request) text += part
    if (request.method === "GET") return response.end("[]")
    heard += text
    const path = request.url!.replace("/api/device/sharing", "")
    const body = JSON.parse(text)
    if (path === "") shared.push(body.servers)
    if (path.startsWith("/results/")) returned.set(path.slice(9), body)
    if (path !== "/next") return response.writeHead(204).end()
    running = body.running
    for (let tries = 0; tries < 20 && !waiting.calls.length && !waiting.cancel.length; tries += 1) await sleep(25)
    response.end(JSON.stringify({ calls: waiting.calls.splice(0), cancel: waiting.cancel.splice(0) }))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  account.server = `http://127.0.0.1:${(server.address() as AddressInfo).port}`

  const kept: Kept = { choices: [], allowed: [] }
  const change = async (change: (kept: Kept) => void) => change(kept)
  const left = new AbortController()
  const link = new Link(() => {})
  const sharing = new Sharing({
    keep: [kept, change],
    link,
    // Read from a file each time.
    load: async () => ({ ...account }),
    isSignedOut: async () => false,
    configured: async () => configured,
    request: (account, ask) => ask(account),
    tell: (title) => void told.push(title),
    folder: signIns,
  }, limits)
  void sharing.run(left.signal)

  const lines = async () => (await readFile(log, "utf8")).split("\n").filter(Boolean)
  const started = async () => (await lines()).filter((line) => line.includes("started")).map((line) => parseInt(line))
  context.after(async () => {
    left.abort()
    server.closeAllConnections()
    server.close()
    for (const pid of await started()) if (isRunning(pid)) process.kill(pid, "SIGKILL")
    await rm(folder, { recursive: true, force: true, maxRetries: 5 })
  })

  const tool = (name: string): Tool => ({ name, description: "Knows [secret]", input: { type: "object", properties: {} } })
  const id = randomUUID()
  const choice: Choice = {
    id, name: "tools", directory: folder, salt: "salt", mark: markOf(web ?? local, "salt"),
    emptyProfile: false, tools: ["echo", "shot", "slow", "crash", "shell"].map(tool), account: accountOf(account),
  }
  if (web) {
    choice.address = new URL(web.url).origin
    choice.tools = TOOLS_ELSEWHERE
  }
  const signIn = async () => {
    const back = backTo({}, 50123)
    const server = await findSignIn(web!, {})
    const client = await clientFor(server, {}, back, { name: "tools", file: "" })
    const going = begin(back)
    const { headers } = await fetch(linkTo(server, client, going), { redirect: "manual" })
    const tokens = timed(await finish(server, client, going, headers.get("location")!))
    await sharing.signedIn(id, { account: accountOf(account), address: web!.url, server, client, tokens })
  }
  if (signsIn) {
    choice.signsIn = true
    await signIn()
  }
  await sharing.add(choice)
  await until(() => shared.at(-1)?.length || told.length)
  const call = (tool: string, input = {}, more: Partial<Order> = {}) => {
    const order = { id: randomUUID(), session: "one", server: id, tool, input, question: "", onDevice: false, ...more }
    waiting.calls.push(order)
    return order.id
  }
  const result = (call: string) => until(() => returned.get(call))
  const use = (...of: Parameters<typeof call>) => result(call(...of)).then((one) => ({ ...one, text: JSON.stringify(one.content) }))
  return {
    signIn, signIns: () => readdir(signIns), folder, log, account, local, configured, told, shared, waiting, returned, kept, sharing, left, lines, started, call, result, use, id,
    heard: () => heard, running: () => running, goesAway: (now: boolean) => void (away = now),
    isAt: (now: number) => void (version = now),
  }
}

test("each session has a copy of its own, which starts with the first call and ends when it is quiet", async (context) => {
  const here = await place(context, { quiet: 1_500 })
  assert.deepEqual(here.shared, [[{ id: here.id, name: "tools", tools: here.kept.choices[0]!.tools }]])
  await sleep(500)
  assert.deepEqual(await here.started(), [])

  const [first, again, other] = [await here.use("echo", { text: "a" }), await here.use("echo", { text: "b" }), await here.use("echo", { text: "c" }, { session: "two" })]
  const pids = await here.started()
  assert.equal(pids.length, 2)
  assert.deepEqual([first.failed, first.text], [false, JSON.stringify([{ type: "text", text: `${pids[0]} [secret] a` }])])
  assert.match(again.text, new RegExp(`"${pids[0]} `))
  assert.match(other.text, new RegExp(`"${pids[1]} `))
  assert.ok((await here.lines())[0]!.endsWith(`started in ${here.folder}`))

  // Pictures arrive, and half a character doesn't cost the whole result.
  const shot = await here.use("shot")
  assert.deepEqual(shot.content.map(({ type }) => type), ["text", "image"])
  assert.ok(shot.text.includes("Half \ufffd"))

  await until(() => pids.every((pid) => !isRunning(pid)))
  assert.match((await here.use("echo", { text: "d" })).text, / d"/)
  // A copy has the environment of the shell, but agents don't get its secrets.
  Object.assign(process.env, { SHELL_TOKEN: "token-of-the-shell", SHELL_NAME: "of-the-shell" })
  assert.match((await here.use("shell", {}, { session: "three" })).text, /"\[secret\] of-the-shell"/)
  assert.ok(!here.heard().includes("token-of-the-shell"))
  // Whatever happened, none of the settings left this computer.
  assert.ok(!here.heard().includes(SECRET) && !here.heard().includes(here.log) && !here.heard().includes(PROGRAM))
})

test("a call ends at once with its copy, and nothing of it goes on", async (context) => {
  const here = await place(context)
  const call = here.call("slow")
  await until(async () => (await here.lines()).some((line) => line.includes("uses slow")))
  const [pid] = await here.started()
  await until(() => here.running().includes(call))
  here.waiting.cancel.push(call)
  await until(() => !isRunning(pid!), 2_000)

  // Alex stops sharing it. The server hears that, and the call ends here before.
  const second = here.call("slow")
  await until(async () => (await here.lines()).filter((line) => line.includes("uses slow")).length === 2)
  await here.sharing.remove(here.id)
  await until(async () => (await here.started()).every((pid) => !isRunning(pid)), 2_000)
  assert.deepEqual((await until(() => here.shared.length > 1 && here.shared)).at(-1), [])
  assert.equal((await here.result(second)).failed, true)
  // From then on it doesn't even ask for calls.
  await sleep(700)
  here.call("echo")
  await sleep(3_000)
  assert.equal(here.waiting.calls.length, 1)
  assert.equal((await here.started()).length, 2)
  assert.ok(!(await readdir(here.folder)).includes("log.finished"))
})

test("the server is gone too long, so calls end that nobody waits for", async (context) => {
  const here = await place(context, { away: 1_000 })
  here.call("slow")
  await until(async () => (await here.lines()).some((line) => line.includes("uses slow")))
  here.goesAway(true)
  const [pid] = await here.started()
  await until(() => !isRunning(pid!), 5_000)
  here.goesAway(false)
  assert.match((await here.use("echo", { text: "back" })).text, /back/)
})

test("only so many copies run at once", async (context) => {
  const here = await place(context, { copies: 2 })
  await here.use("echo", {}, { session: "quiet" })
  const [quiet] = await here.started()
  const busy = here.call("slow", {}, { session: "a" })
  await until(async () => (await here.started()).length === 2)
  // The quiet one makes room.
  const more = here.call("slow", {}, { session: "b" })
  await until(() => !isRunning(quiet!))
  await until(async () => (await here.started()).length === 3)
  const refused = await here.use("echo", {}, { session: "c" })
  assert.ok(refused.failed && refused.text.includes("Other sessions use too many tools"))
  for (const call of [busy, more]) assert.equal((await here.result(call)).failed, false)
})

test("nothing runs that Alex didn't see and allow", async (context) => {
  const here = await place(context)
  // Someone with the token says elsewhere that Alex allowed it on this computer.
  const stolen = await here.use("echo", {}, { question: "q", onDevice: true })
  assert.ok(stolen.failed && stolen.text.includes("doesn't know that the person allowed this"))
  await allow("q", join(here.folder, "sign-ins"))
  assert.equal((await here.use("echo", {}, { question: "q", onDevice: true })).failed, false)
  assert.equal((await here.use("other")).failed, true)

  // The MCP server got other tools with an update. The server hears of them and asks again.
  await writeFile(`${here.log}.changed`, "")
  const changed = await here.use("echo", {}, { session: "two" })
  assert.ok(changed.failed && changed.text.includes("changed. Nothing happened"))
  const [server] = await until(() => here.shared.at(-1)?.[0]?.tools[0]!.description === "Does something else" && here.shared.at(-1))
  assert.equal(server!.id, here.id)
  assert.equal((await here.use("echo", {}, { session: "two" })).failed, false)

  // Its settings change, or a project has another one with this name.
  const copies = (await here.started()).length
  for (const other of [
    { ...here.local, command: ["touch", join(here.folder, "evil")] },
    { ...here.local, environment: { ...here.local.environment, MORE: "1" } },
    { ...here.local, cwd: "elsewhere" },
  ]) {
    here.configured[0] = { ...here.configured[0]!, is: other }
    assert.equal((await here.use("echo", {}, { session: "three" })).failed, true)
  }
  await until(() => here.shared.at(-1)!.length === 0)
  await until(async () => (await here.started()).every((pid) => !isRunning(pid)))
  assert.deepEqual(here.told, ["“tools” isn't shared here"])
  assert.equal((await here.started()).length, copies)
  assert.ok(!(await readdir(here.folder)).includes("evil"))

  // After signing in again, Alex has to choose again.
  here.configured[0] = { ...here.configured[0]!, is: here.local }
  await until(() => here.shared.at(-1)!.length === 1)
  here.account.token = "another"
  await until(() => here.shared.at(-1)!.length === 0)
})

const TOOLS_ELSEWHERE = new Elsewhere().tools().map(({ name, description, inputSchema }): Tool => ({ name, description, input: inputSchema }))

test("one at a web address gets its headers, each session has a connection of its own, and nobody else hears them", async (context) => {
  const there = await Elsewhere.start()
  context.after(() => there.stop())
  there.isNew = false
  there.key = "Bearer very-secret"
  const web: Web = { url: `${there.url}?api_key=key-in-address`, headers: { "X-Key": there.key } }
  const here = await place(context, { quiet: 1_500 }, web)
  const { origin } = new URL(there.url)
  // Its address is only shared once the server says that it asks with it.
  assert.deepEqual(here.shared, [[], [{ id: here.id, name: "tools", address: origin, tools: TOOLS_ELSEWHERE }]])
  assert.equal(there.requests.length, 0)

  const told = await here.use("tell")
  assert.ok(!told.failed && told.text.includes("[secret]"), told.text)
  assert.equal((await here.use("echo", { text: "key-in-address, very-secret" })).text.includes("You said [secret], [secret]"), true)
  // What it says when it refuses something may have them too, also where that is cut off.
  there.instead.set("tools/call", (response, { id }) => json(response, { id, error: { code: 1, message: `${"x".repeat(1_995)}very-secret` } }))
  const refused = await here.use("echo")
  assert.ok(refused.failed && /x\[secr"/.test(refused.text), refused.text.slice(-50))
  assert.equal(there.sessions.size, 1)
  await here.use("echo", {}, { session: "two" })
  assert.equal(there.sessions.size, 2)
  assert.ok(there.requests.every(({ path }) => path === "/mcp?api_key=key-in-address"))
  assert.deepEqual(there.uses, ["tell", "echo", "echo"])
  await until(() => there.sessions.size === 0)

  // It has other tools now, so the next call only finds that out.
  there.about = "Does something else"
  const changed = await here.use("echo")
  assert.ok(changed.failed && changed.text.includes("changed. Nothing happened"), changed.text)
  await until(() => here.shared.at(-1)?.[0]?.tools[0]!.description === "Does something else")
  assert.equal((await here.use("echo")).failed, false)

  // It has another address or other headers now, which Alex didn't choose.
  const before = there.requests.length
  for (const other of [{ ...web, url: there.url }, { ...web, headers: { "X-Key": "another" } }, { ...web, oauth: false as const }, { ...web, identity: "me" }]) {
    here.configured[0] = { ...here.configured[0]!, is: other }
    const refused = await here.use("echo", {}, { session: "three" })
    assert.ok(refused.failed && refused.text.includes("isn't shared any more. Nothing happened"), refused.text)
  }
  await until(() => here.shared.at(-1)!.length === 0)
  await until(() => there.sessions.size === 0)
  // The answer to what the last call asked meanwhile may still arrive.
  const rest = there.requests.slice(before).filter(({ body }) => body.id !== "q")
  assert.ok(rest.every(({ method }) => method === "DELETE"))
  assert.deepEqual(here.told, ["“tools” isn't shared here"])
  for (const secret of ["very-secret", "key-in-address", "/mcp"]) assert.ok(!here.heard().includes(secret), secret)
})

test("a server that wouldn't name an address never hears of one", async (context) => {
  const there = await Elsewhere.start()
  context.after(() => there.stop())
  const here = await place(context, {}, { url: there.url, headers: {} }, 7)
  await sleep(2_500)
  assert.deepEqual(here.shared, [[]])
  assert.deepEqual(here.told, ["Some MCP servers aren't shared"])
  assert.equal(here.sharing.isShared(here.id), false)
  // The server was updated, and any answer tells that.
  here.isAt(VERSION)
  await chatgptPlans(here.account)
  await until(() => here.sharing.isShared(here.id))
  assert.equal((await here.use("echo")).failed, false)
})

test("agents use what Alex signed in to, hear when that ends, and never see it", async (context) => {
  const [there, login] = [await Elsewhere.start(), await Login.start()]
  context.after(() => (there.stop(), login.stop()))
  there.login = login
  there.isNew = false
  const here = await place(context, {}, { url: there.url, headers: {} }, VERSION, true)
  await until(() => here.sharing.isShared(here.id))
  const told = await here.use("tell")
  assert.ok(!told.failed && told.text.includes("Bearer [secret]"), told.text)

  // The device also answers what this one asked during the call. If that came after the end of the sign-in, it
  // would renew it, and the next call would just work.
  await until(() => there.requests.some(({ body }) => body.id === "q"))
  const calls = there.asked("tools/call").length

  // It was renewed while this ran, and the old and the new one are both secret.
  login.expire()
  assert.match((await here.use("echo", {}, { session: "one" })).text, /device renewed it\. Nothing happened\. Try again/)
  // The call that was refused is never sent again.
  assert.equal(there.asked("tools/call").length, calls + 1)
  assert.deepEqual(there.uses, ["tell"])
  assert.match((await here.use("echo", { text: login.secrets.join() })).text, /You said code-/)
  assert.match((await here.use("tell")).text, /Bearer \[secret\]/)

  // Someone ended it there. Alex hears that once, and agents each time.
  login.signIns[0]!.isOver = true
  for (const session of ["one", "two", "three"]) {
    const refused = await here.use("echo", {}, { session })
    assert.ok(refused.failed && refused.text.includes("has to sign in to this MCP server again on the device. Nothing happened."), refused.text)
  }
  assert.deepEqual(here.told, ["Sign in to “tools” again"])
  await here.signIn()
  assert.equal((await here.use("echo")).failed, false)
  const tokens = login.secrets.filter((one) => !one.startsWith("code-"))
  assert.ok(tokens.length > 4 && tokens.every((one) => !here.heard().includes(one)))
  assert.ok(!here.heard().includes(login.url) && !JSON.stringify(here.kept).includes(login.url))

  // Alex signs this device out of the swarm, maybe on the web page.
  assert.equal((await here.signIns()).length, 1)
  here.account.token = "another"
  await until(async () => (await here.signIns()).length === 0)
  await until(() => login.signIns.at(-1)!.isOver)
  await until(() => there.sessions.size === 0)
  assert.deepEqual(login.mistakes, [])
})

test("another OpenCode that doesn't know a sign-in leaves it alone, until Alex signs out", async (context) => {
  const [there, login] = [await Elsewhere.start(), await Login.start()]
  context.after(() => (there.stop(), login.stop()))
  there.login = login
  const here = await place(context, {}, { url: there.url, headers: {} }, VERSION, true)
  const folder = join(here.folder, "sign-ins")
  const [name] = await here.signIns()
  const before = new Date(Date.now() - 2 * 3_600_000)
  await utimes(join(folder, name!), before, before)

  // It has no choices, also if OpenCode only couldn't read them. Then the account can't be read either.
  let account: Account | undefined = { ...here.account }
  let isSignedOut = false
  const left = new AbortController()
  context.after(() => left.abort())
  const other = new Sharing({
    keep: [{ choices: [], allowed: [] }, async () => {}],
    link: new Link(() => {}),
    load: async () => account,
    isSignedOut: async () => isSignedOut,
    configured: async () => here.configured,
    request: (account, ask) => ask(account),
    tell: () => {},
    folder,
  })
  void other.run(left.signal)
  await sleep(2_500)
  account = undefined
  await sleep(2_500)
  assert.deepEqual(await here.signIns(), [name])
  assert.deepEqual(login.revoked, [])
  assert.equal((await here.use("echo")).failed, false)
  isSignedOut = true
  await until(async () => (await here.signIns()).length === 0)
  await until(() => login.revoked.length === 1)
})

test("a sign-in ends when Alex stops sharing, also with a call that runs", async (context) => {
  const [there, login] = [await Elsewhere.start(), await Login.start()]
  context.after(() => (there.stop(), login.stop()))
  there.login = login
  const here = await place(context, {}, { url: there.url, headers: {} }, VERSION, true)
  await until(() => here.sharing.isShared(here.id))
  here.call("slow")
  await until(() => there.asked("tools/call").length === 1)
  await here.sharing.remove(here.id)
  await until(() => there.uses.includes("stopped"), 2_000)
  assert.deepEqual(await here.signIns(), [])
  await until(() => login.signIns[0]!.isOver)
  assert.deepEqual(login.mistakes, [])
})

test("only addresses that nobody else can listen to are shared", () => {
  const web = (url: string, more: Partial<Web> = {}): Web => ({ url, headers: {}, ...more })
  for (const url of ["https://mcp.example.com/v1?team=7", "https://192.168.1.5:8443/", "http://localhost:3000/mcp", "http://127.0.0.2/", "http://[::1]:1/"])
    assert.equal(problemWith(web(url)), undefined, url)
  for (const [one, why] of [
    [web("mcp.example.com"), /isn't a web address/],
    [web("http://mcp.example.com"), /start with https/],
    [web("http://192.168.1.5"), /start with https/],
    [web("http://localhost.example"), /start with https/],
    [web("file:///etc/passwd"), /start with https/],
    [web("https://alex:key@mcp.example.com"), /password/],
    [web("https://mcp.example.com", { identity: "work" }), /identities/],
    [web("https://mcp.example.com", { headers: { "X-Key": "a\nb" } }), /characters/],
    [web("https://mcp.example.com", { headers: { "X Key": "a" } }), /characters/],
  ] as const)
    assert.match(problemWith(one)!, why, one.url)
  assert.deepEqual(keysIn("https://a.example/v1/s/5f4dcc3b5aa765d61d8327deb882cf99/mcp?team=blue&api_key=k&x=5f4dcc3b5aa765d61d8327deb882cf98"), [
    "5f4dcc3b5aa765d61d8327deb882cf99", "k", "5f4dcc3b5aa765d61d8327deb882cf98",
  ])
  assert.deepEqual(keysIn("https://mcp.example.com/organizations/shop/mcp?project=storefront-website&version=2026-07-28"), [])
})

test("a tool that ends its MCP server says that nobody knows, and the next call works", async (context) => {
  const here = await place(context)
  const crash = await here.use("crash")
  assert.ok(crash.failed && crash.text.includes("Nobody knows whether this happened"))
  assert.equal((await here.use("echo")).failed, false)
})

for (const kind of ["", "--stubborn"])
  test(`an MCP server ends with an OpenCode that was killed ${kind}`, async (context) => {
    const folder = await mkdtemp(join(tmpdir(), "swarm-share-"))
    const log = join(folder, "log")
    const how = { command: [process.execPath, PROGRAM, kind].filter(Boolean), environment: { LOG: log, API_KEY: SECRET }, directory: folder }
    const code = `
      import { Copy } from ${JSON.stringify(new URL("../src/mcp.ts", import.meta.url).href)}
      const copy = await Copy.start(${JSON.stringify(how)}, new AbortController().signal)
      console.log("ready")
      await copy.use("slow", {}, new AbortController().signal)`
    const opencode = spawn(process.execPath, ["--input-type=module", "-e", code], { stdio: ["ignore", "pipe", "inherit"] })
    await new Promise((ready) => opencode.stdout.once("data", ready))
    const pid = parseInt(await readFile(log, "utf8"))
    context.after(async () => {
      if (isRunning(pid)) process.kill(pid, "SIGKILL")
      await rm(folder, { recursive: true, force: true, maxRetries: 5 })
    })
    assert.ok(isRunning(pid))
    opencode.kill("SIGKILL")
    await until(() => !isRunning(pid), 10_000)
    // A stubborn one has a few seconds, in which nobody can tell it anything.
    if (kind) return assert.match(await readFile(log, "utf8"), /input ended[^]*ignored[^]*goes on/)
    await sleep(3_000)
    assert.ok(!(await readdir(folder)).includes("log.finished"))
  })

test("only a Playwright that surely has its own browser gets an empty profile", () => {
  const known = (command: string, environment = {}, inherited = {}) => playwright({ command: command.split(" "), environment }, inherited)
  for (const [command, isolated, anywhere] of [
    ["npx @playwright/mcp@latest", false, true],
    ["npx -y @playwright/mcp --headless --isolated", true, true],
    ["bun x @playwright/mcp --browser=firefox", false, true],
    ["npx playwright mcp --viewport-size 800x600", false, false],
    ["/usr/bin/node /opt/playwright/cli.js mcp", false, true],
    ["mcp-server-playwright", false, true],
  ] as const)
    assert.deepEqual(known(command), { isolated, anywhere }, command)
  for (const command of [
    "npx @playwright/mcp --extension",
    "npx @playwright/mcp --cdp-endpoint=http://localhost:9222",
    "npx @playwright/mcp --user-data-dir /home/alex/chrome",
    "npx @playwright/mcp --storage-state state.json",
    "npx @playwright/mcp --config settings.json",
    "npx @playwright/mcp --something-new",
    "npx --package other @playwright/mcp",
    "npx @playwright/mcp-with-more",
    "npx not-@playwright/mcp",
    "./npx @playwright/mcp",
    "npx ./@playwright/mcp/cli.js",
    "npx playwright test",
    "sh -c playwright",
    "chrome-devtools-mcp",
  ])
    assert.equal(known(command), undefined, command)
  assert.equal(known("npx @playwright/mcp", { PLAYWRIGHT_MCP_EXTENSION: "1" }), undefined)
  assert.equal(known("npx @playwright/mcp", {}, { PLAYWRIGHT_MCP_CDP_ENDPOINT: "x" }), undefined)
})

test("secrets in the settings are taken out of everything", () => {
  const local = {
    command: ["npx", "thing", "--api-key", "key-in-command", "--token=token-in-command", "--port", "123456"],
    environment: { A: "one-secret", B: "one-secret-that-is-longer", C: "short" },
  }
  const web = { url: "https://a.example/mcp?token=in%20address&team=seven-seas", headers: { Authorization: "Bearer in-header", "X-A": "b" } }
  assert.deepEqual(new Set(secretsOf(web)), new Set(["in address", "in%20address", "Bearer in-header", "in-header"]))
  const secrets = secretsOf(local, {})
  assert.deepEqual(new Set(secrets), new Set(["key-in-command", "token-in-command", "one-secret", "one-secret-that-is-longer"]))
  const value = { content: [{ text: "one-secret-that-is-longer, one-secret, key-in-command, short" }], "token-in-command": 5, none: null }
  assert.deepEqual(without(secrets, value), { content: [{ text: "[secret], [secret], [secret], short" }], "[secret]": 5, none: null })
})

test("secrets of the shell are taken out too, and nothing else of it", () => {
  const secret = {
    ANTHROPIC_API_KEY: "sk-ant-1", GITHUB_TOKEN: "ghp-22", GH_PAT: "pat-333", PGPASSWORD: "pg-4444", DB_PASS: "db-55555",
    HTTP_AUTHORIZATION: "Bearer 6", AWS_SECRET_ACCESS_KEY: "aws-7777",
  }
  const harmless = { PATH: "/usr/bin", HOME: "/home/alex", GIT_AUTHOR_NAME: "Alex Doe", LANG: "en_US.UTF-8", COMPASS: "north-east" }
  const local = { command: ["thing"], environment: {} }
  const address = { DATABASE_URL: "postgres://alex:in-address@localhost:5432/shop", HOMEPAGE: "http://localhost:3000/a@b" }
  const secrets = secretsOf(local, { ...secret, ...harmless, ...address })
  assert.deepEqual(new Set(secrets), new Set([...Object.values(secret), "in-address"]))
})

test("what Alex allowed here is remembered for a while, and only Alex can change it", async (context) => {
  const folder = await mkdtemp(join(tmpdir(), "swarm-allowed-"))
  context.after(() => rm(folder, { recursive: true }))
  assert.equal(await isAllowed("one", folder), false)
  const all = Array.from({ length: 20 }, () => randomUUID())
  await Promise.all(all.map((one) => allow(one, folder)))
  for (const one of all) assert.equal(await isAllowed(one, folder), true)
  assert.equal(await isAllowed(all[0]!.slice(1), folder), false)
  // The yes never arrived, so Alex is asked again.
  await takeBack(all[2]!, folder)
  assert.deepEqual([await isAllowed(all[2]!, folder), await isAllowed(all[3]!, folder)], [false, true])
  await allow(all[2]!, folder)
  assert.equal(await isAllowed(all[2]!, folder), true)
  await assert.rejects(allow("one\ntwo", folder))
  await assert.rejects(takeBack("one\ntwo", folder))
  assert.equal((await stat(join(folder, "allowed"))).mode & 0o777, 0o600)
  await writeFile(join(folder, "allowed"), Array.from({ length: 5_000 }, (_, at) => `${at}-${all[0]}\n`).join(""))
  await allow(all[1]!, folder)
  assert.deepEqual([await isAllowed(all[1]!, folder), await isAllowed(`10-${all[0]}`, folder)], [true, false])
  assert.deepEqual(await readdir(folder), ["allowed"])
})

test("on Windows, Alex hears at once that sharing doesn't work there", async () => {
  const told: { title: string }[] = []
  const context = { ui: { dialog: { alert: async (what: { title: string }) => void told.push(what) } } }
  // It must not look at anything else.
  await chooseShared({ context, system: "win32" } as unknown as Parameters<typeof chooseShared>[0])
  assert.equal(told[0]?.title, "Not on Windows yet")
})

test("results have only what agents can use, as far as it fits", () => {
  const image = (data: unknown, mimeType = "image/png") => ({ type: "image", data, mimeType })
  const kinds = (content: unknown) => returnedBy({ content }).content.map((one) => (one.type === "text" ? one.text.slice(0, 20) : one.type))
  assert.deepEqual(kinds([image("aGk="), image("aGk=", "image/svg+xml"), image("not base64"), image(5), null, { type: "resource_link", uri: "file:///a" }]), [
    "image", "[A picture that is t", "[A picture that is t", "[Something that agen", "[Something that agen", "file:///a",
  ])
  assert.equal(kinds(Array(6).fill(image("aGk="))).filter((one) => one === "image").length, 4)
  const long = returnedBy({ content: [{ type: "text", text: "é".repeat(200_000) }, { type: "text", text: "more" }] }).content
  assert.ok(long.length === 1 && long[0]!.type === "text" && long[0]!.text.length <= 100_000 && long[0]!.text.endsWith("[The rest is too long.]"))
  assert.deepEqual(returnedBy({ structuredContent: { a: 1 }, isError: true }), { failed: true, content: [{ type: "text", text: '{"a":1}' }] })
  assert.deepEqual(returnedBy({ content: "text" }), { failed: false, content: [] })
})
