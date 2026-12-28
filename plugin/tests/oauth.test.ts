import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { randomUUID } from "node:crypto"
import { mkdtemp, readdir, readFile, rm, stat, symlink, utimes, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test, type TestContext } from "node:test"

import { problemWith, type Web } from "../src/configured.ts"
import { backTo, begin, clientFor, findSignIn, finish, isPrivate, linkTo, portOf } from "../src/oauth.ts"
import { SignIns, timed } from "../src/signins.ts"
import { NeedsSignIn, type Wants, WebCopy } from "../src/web.ts"
import { Elsewhere } from "./elsewhere.ts"
import { Login } from "./login.ts"

const LEFT = new AbortController().signal
const BACK = "http://127.0.0.1:50123/callback"
const WHERE = { name: "tracker", file: "opencode.json" }
const why = (asked: Promise<unknown>) => asked.then((result) => `worked: ${JSON.stringify(result)}`, ({ message }: Error) => message)

/** An MCP server and its sign-in server, and what Alex does with them. */
async function place(context: TestContext) {
  const [there, login] = [await Elsewhere.start(), await Login.start()]
  there.login = login
  const folder = await mkdtemp(join(tmpdir(), "swarm-sign-in-"))
  context.after(async () => {
    there.stop()
    login.stop()
    await rm(folder, { recursive: true, force: true })
  })
  const web: Web = { url: there.url, headers: { "X-Team": "very-secret" } }
  const wants = async (): Promise<Wants> => {
    const error = await WebCopy.start(web, LEFT).catch((error) => error)
    assert.ok(error instanceof NeedsSignIn, String(error))
    return error.wants
  }
  const find = async () => findSignIn(web, await wants())
  /** Goes to the page, as the browser does, and returns the address that it leads to. */
  const visit = async (link: string) => {
    const { status, headers } = await fetch(link, { redirect: "manual" })
    assert.equal(status, 302)
    return headers.get("location")!
  }
  const signIn = async () => {
    const server = await find()
    const client = await clientFor(server, web.oauth || {}, BACK, WHERE)
    const going = begin(BACK)
    return { server, client, tokens: await finish(server, client, going, await visit(linkTo(server, client, going))) }
  }
  const ended: string[] = []
  const signIns = new SignIns((id) => void ended.push(id), folder)
  /** Signs in and keeps it. */
  const keep = async (id = randomUUID() as string, account = "alex") => {
    const { server, client, tokens } = await signIn()
    await signIns.save(id, { account, address: web.url, server, client, tokens: timed(tokens) })
    return id
  }
  return { there, login, folder, web, wants, find, visit, signIn, signIns, keep, ended }
}

test("Alex signs in as the specification wants it, and the MCP server lets them in", async (context) => {
  const { there, login, web, signIn, signIns, keep } = await place(context)
  const { client, server } = await signIn()
  assert.deepEqual([client.method, client.secret, server.scope, server.resource], ["none", undefined, "read offline_access", there.url])
  const id = await keep()
  // Each sign-in is another client, because the port changes.
  assert.equal(login.clients.size, 2)
  const copy = await WebCopy.start(web, LEFT, signIns.credentials(id, web.url))
  await copy.tools(LEFT)
  assert.match(JSON.stringify(await copy.use("echo", { text: "a" }, LEFT)), /You said a/)
  assert.deepEqual(login.mistakes, [])
  // The settings are only for the MCP server, and the token too.
  assert.ok(login.requests.every(({ headers }) => !headers["x-team"] && !headers.authorization))
  assert.ok(there.requests.filter(({ path }) => path !== "/mcp").every(({ headers }) => !headers["x-team"] && !headers.authorization))
  assert.ok(there.requests.every(({ path }) => !path.includes("access-")))
})

test("a client from the settings is used, with its secret and its port", async (context) => {
  const { login, web, signIn, find, signIns, keep } = await place(context)
  login.clients.set("alex-app", { method: "client_secret_basic", secret: "very/secret:+", backs: [BACK] })
  web.oauth = { client_id: "alex-app", client_secret: "very/secret:+", callback_port: 50123, scope: "read write" }
  assert.equal(backTo(web.oauth, portOf(web.oauth)), BACK)
  assert.equal((await find()).scope, "read write offline_access")
  await signIn()
  assert.equal(login.asked("/register").length, 0)
  login.lasts = 0
  const credentials = signIns.credentials(await keep(), web.url)
  await credentials.token()
  assert.deepEqual(login.mistakes, [])

  // One that is registered can get a secret too.
  web.oauth = {}
  login.about = { token_endpoint_auth_methods_supported: ["client_secret_post"] }
  assert.equal((await signIn()).client.method, "client_secret_post")
  assert.deepEqual(login.mistakes, [])
  assert.equal(backTo({ redirect_uri: "http://localhost:7000/back" }, 1), "http://localhost:7000/back")
  assert.equal(portOf({ redirect_uri: "http://localhost:7000/back" }), 7000)
  for (const redirect_uri of ["https://evil.example/back", "http://192.168.1.5/back", "opencode://back", "x"])
    assert.match(problemWith({ ...web, oauth: { redirect_uri } })!, /redirect_uri/)
})

test("without a way to register, Alex reads exactly what to add and where", async (context) => {
  const { login, find } = await place(context)
  const register = async () => clientFor(await find(), {}, BACK, WHERE)
  const says = /Register an app there yourself.*http:\/\/127\.0\.0\.1:8765\/callback.*“tracker” in opencode\.json.*"oauth": \{ "client_id": "…", "callback_port": 8765 \}.*"client_secret"/s
  login.instead.set("/register", (response) => response.writeHead(403).end())
  assert.match(await why(register()), says)
  login.about = { registration_endpoint: undefined }
  assert.match(await why(register()), says)
  // What Alex adds then leads to the address that they registered.
  assert.equal(backTo({ callback_port: 8765 }, 8765), "http://127.0.0.1:8765/callback")
})

test("a hostile sign-in server, or an MCP server that names one, gets nothing", async (context) => {
  const { there, login, web, find, wants, visit } = await place(context)
  const PKCE = /PKCE with S256/
  const UNSAFE = /names an address that isn't a safe one, so nothing was sent/
  for (const [what, about, says] of [
    ["another issuer", { issuer: "https://login.example.com" }, /says that it is another sign-in server/],
    ["almost the same issuer", { issuer: `${login.url}/` }, /says that it is another sign-in server/],
    ["no issuer", { issuer: undefined }, /says that it is another sign-in server/],
    ["no PKCE", { code_challenge_methods_supported: undefined }, PKCE],
    ["weak PKCE", { code_challenge_methods_supported: ["plain"] }, PKCE],
    ["a page without https", { authorization_endpoint: "http://login.example.com/authorize" }, UNSAFE],
    ["a page that runs something", { authorization_endpoint: "javascript:alert(1)" }, UNSAFE],
    ["a file", { token_endpoint: "file:///etc/passwd" }, UNSAFE],
    ["a password in it", { token_endpoint: "https://a:b@login.example.com/" }, UNSAFE],
    ["no address", { token_endpoint: undefined }, UNSAFE],
    ["the home network", { registration_endpoint: "http://192.168.1.1/" }, UNSAFE],
  ] as const) {
    login.about = about
    assert.match(await why(find()), says, what)
  }
  login.about = {}

  for (const [what, signsIn, says] of [
    ["a token for something else", { resource: "https://bank.example.com/mcp" }, /for something else/],
    ["a token for another path", { resource: `${there.url}/more` }, /for something else/],
    ["a token for a similar path", { resource: there.url.slice(0, -1) }, /for something else/],
    ["no resource", { resource: undefined }, /for something else/],
    ["nowhere", { authorization_servers: [] }, /doesn't say where to sign in/],
    ["an unsafe one", { authorization_servers: ["http://login.example.com"] }, UNSAFE],
  ] as const) {
    there.signsIn = signsIn
    assert.match(await why(find()), says, what)
  }
  there.signsIn = {}
  there.challenge = 'Bearer resource_metadata="http://169.254.169.254/latest"'
  assert.match(await why(find()), /look for its sign-in at another address, so nothing was sent there/)
  there.challenge = undefined

  // An MCP server on the internet can't lead this computer into Alex's network.
  const far = { computer: false, network: false }
  const metadata = (await wants()).metadata!
  assert.match(await why(findSignIn(web, { metadata }, far)), UNSAFE)
  const before = login.requests.length
  for (const address of ["https://192.168.1.1", "https://127.0.0.1", "https://localhost", "https://a.localhost", "https://[::1]", "https://[::ffff:10.0.0.1]", "https://2130706433", "https://169.254.169.254"]) {
    there.signsIn = { authorization_servers: [address] }
    assert.match(await why(findSignIn(web, { metadata }, far)), /in your own network \(https:.*Nothing was sent there/, address)
  }
  there.signsIn = {}

  // Redirects aren't followed, and no answer can be endless.
  for (const instead of [
    (response) => response.writeHead(302, { location: `${login.url}/elsewhere` }).end(),
    (response) => response.writeHead(200).end("<html>"),
    (response) => response.writeHead(200).end("x".repeat(2 * 1024 * 1024)),
  ] as Parameters<typeof login.instead.set>[1][]) {
    login.instead.set("/.well-known/oauth-authorization-server", instead)
    assert.match(await why(find()), /doesn't say how to sign in there|can't get an answer/)
  }
  assert.equal(login.asked("/elsewhere").length, 0)
  assert.ok(login.requests.slice(before).every(({ path }) => path.startsWith("/.well-known/")))

  // The answer has to be from this server, for this sign-in.
  const server = await find()
  const client = await clientFor(server, {}, BACK, WHERE)
  const OTHER = /another sign-in server than the one that you chose/
  for (const [what, answer, says] of [
    ["another state", (back) => back.searchParams.set("state", "other"), /answer to another sign-in/],
    ["two states", (back) => back.searchParams.append("state", "other"), /answer to another sign-in/],
    ["another issuer", (back) => back.searchParams.set("iss", "https://login.example.com"), OTHER],
    ["no issuer, although it says one", (back) => back.searchParams.delete("iss"), OTHER],
    ["an error from another issuer", (back) => (back.searchParams.set("iss", "https://a.example"), back.searchParams.set("error", "x")), OTHER],
    ["two codes", (back) => back.searchParams.append("code", "other"), /no code in it/],
    ["no", (back) => back.searchParams.set("error", "access_denied"), /refused or cancelled on that page/],
    ["its own words", (back) => back.searchParams.set("error", "Call 555-0100"), /^Its sign-in server refused this\.$/],
  ] as [string, (back: URL) => void, RegExp][]) {
    login.answer = answer
    const going = begin(BACK)
    assert.match(await why(finish(server, client, going, await visit(linkTo(server, client, going)))), says, what)
  }
  assert.equal(login.asked("/token").length, 0)
  login.answer = () => {}

  // A code that was made for another sign-in or another resource is worth nothing.
  const [mine, other] = [begin(BACK), begin(BACK)]
  const stolen = new URL(await visit(linkTo({ ...server, resource: "https://bank.example.com/mcp" }, client, other)))
  stolen.searchParams.set("state", mine.state)
  assert.match(await why(finish(server, client, mine, stolen.href)), /gave no access \(invalid_grant\)\.$/)
  const [bank] = [await visit(linkTo({ ...server, resource: "https://bank.example.com/mcp" }, client, mine))]
  assert.match(await why(finish(server, client, mine, bank)), /gave no access \(invalid_target\)\.$/)
  assert.deepEqual(login.signIns, [])
  // It repeats what it got in its answer, and nobody sees that.
  for (const [, says] of [[1, await why(finish(server, client, mine, bank))]] as const) assert.ok(!/code-|Wrong/.test(says), says)
})

test("addresses that others on the internet can't reach are known", () => {
  for (const ip of ["10.1.2.3", "172.31.0.1", "192.168.0.1", "127.0.0.2", "169.254.169.254", "100.64.0.1", "0.0.0.0", "255.255.255.255", "::1", "::", "fd00::1", "fe80::1", "::ffff:192.168.0.1", "::ffff:c0a8:1", "64:ff9b::a00:1", "2002:a00:1::"])
    assert.equal(isPrivate(ip), true, ip)
  for (const ip of ["1.1.1.1", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:1.1.1.1"]) assert.equal(isPrivate(ip), false, ip)
})

test("only Alex can read a sign-in, and it is only for its address", async (context) => {
  const { login, folder, web, signIns, keep } = await place(context)
  const id = await keep()
  const file = join(folder, `mcp-${id}.json`)
  assert.deepEqual([(await stat(file)).mode & 0o777, (await stat(folder)).mode & 0o777], [0o600, 0o700])
  assert.deepEqual(await readdir(folder), [`mcp-${id}.json`])
  assert.equal(await signIns.isOver(id), false)
  assert.match(await why(signIns.credentials(id, `${web.url}?other`).token()), /has to sign in to this MCP server again.*Nothing happened/)
  const secrets = signIns.secretsOf(id)
  assert.equal(secrets.length, 2)
  assert.ok(secrets.every((one) => login.secrets.includes(one)))
  // Nobody can have it read or write another file.
  const kept = await readFile(file, "utf8")
  await rm(file)
  await writeFile(join(folder, "other"), kept)
  await symlink(join(folder, "other"), file)
  assert.equal(await signIns.isOver(id), true)
})

test("ending a sign-in deletes it here and ends it there", async (context) => {
  const { there, login, folder, web, signIns, keep } = await place(context)
  const until = async (what: () => boolean) => {
    for (let tries = 0; !what(); tries += 1) {
      assert.ok(tries < 200)
      await new Promise((soon) => setTimeout(soon, 20))
    }
  }
  const [one, two, three] = [await keep(), await keep(), await keep(undefined, "riley")]
  await signIns.end(one)
  assert.equal((await readdir(folder)).length, 2)
  await until(() => login.signIns[0]!.isOver)
  assert.equal(login.revoked.length, 1)
  // Another sign-in to the swarm, and one that nobody shares any more.
  await writeFile(join(folder, `mcp-${two}.json.lock`), "")
  const [old, ancient] = [2 / 24, 31].map((days) => new Date(Date.now() - days * 24 * 3_600_000)) as [Date, Date]
  await signIns.endOthers("alex", [])
  assert.deepEqual((await readdir(folder)).sort(), [`mcp-${two}.json`, `mcp-${two}.json.lock`])
  await utimes(join(folder, `mcp-${two}.json.lock`), old, old)
  await utimes(join(folder, `mcp-${two}.json`), old, old)
  // Another OpenCode may share this one.
  await signIns.endOthers("alex", [])
  assert.deepEqual(await readdir(folder), [`mcp-${two}.json`])
  // Whoever shares or uses it keeps it for longer.
  const age = async () => Date.now() - (await stat(join(folder, `mcp-${two}.json`))).mtimeMs
  for (const keeps of [() => signIns.endOthers("alex", [two]), () => signIns.credentials(two, web.url).token()]) {
    await utimes(join(folder, `mcp-${two}.json`), ancient, ancient)
    await keeps()
    assert.ok((await age()) < 60_000)
  }
  // One that can't be read right now says nothing about whose it is.
  const kept = await readFile(join(folder, `mcp-${two}.json`))
  await writeFile(join(folder, `mcp-${two}.json`), "{")
  await signIns.endOthers("riley", [])
  assert.deepEqual(await readdir(folder), [`mcp-${two}.json`])
  await writeFile(join(folder, `mcp-${two}.json`), kept)
  await utimes(join(folder, `mcp-${two}.json`), ancient, ancient)
  await signIns.endOthers("alex", [])
  assert.deepEqual(await readdir(folder), [])

  // Signing out ends only what belongs to that sign-in.
  const [first, second] = [await keep(), await keep(undefined, "riley")]
  await signIns.endOf("alex")
  assert.deepEqual([await signIns.isOver(first), await signIns.isOver(second)], [true, false])
  const last = await keep()
  // The sign-in server is away, which nobody has to wait for.
  login.instead.set("/revoke", () => {})
  await signIns.endOthers("", [])
  assert.deepEqual(await readdir(folder), [])
  assert.equal(await signIns.isOver(last), true)
  assert.ok(three)
  await until(() => login.asked("/revoke").length === 6)

  // Some end everything that a client has there, and this one is for more than one sign-in.
  login.clients.set("alex-app", { method: "none", backs: [BACK] })
  web.oauth = { client_id: "alex-app" }
  const before = login.revoked.length
  const [mine, other] = [await keep(), await keep()]
  await signIns.end(mine)
  await keep(other)
  await new Promise((soon) => setTimeout(soon, 200))
  assert.equal(login.revoked.length, before)
  await signIns.end(other)
  await until(() => login.revoked.length === before + 1)
  assert.deepEqual([login.mistakes, there.uses], [[], []])
})

test("a sign-in is renewed once for everyone who needs it, also in another OpenCode", async (context) => {
  const { login, folder, web, signIns, keep } = await place(context)
  login.lasts = 0
  const id = await keep()
  login.lasts = 3600
  const credentials = signIns.credentials(id, web.url)
  const other = `
    import { SignIns } from ${JSON.stringify(new URL("../src/signins.ts", import.meta.url).href)}
    const { token } = new SignIns(() => {}, ${JSON.stringify(folder)}).credentials(${JSON.stringify(id)}, ${JSON.stringify(web.url)})
    console.log((await Promise.all([token(), token()])).join())`
  const others = [1, 2, 3].map(() => {
    const opencode = spawn(process.execPath, ["--input-type=module", "-e", other], { stdio: ["ignore", "pipe", "inherit"] })
    return new Promise<string>((said) => opencode.stdout.once("data", (data) => said(String(data).trim())))
  })
  const all = [...(await Promise.all([credentials.token(), credentials.token()])), ...(await Promise.all(others)).flatMap((one) => one.split(","))]
  assert.equal(all.length, 8)
  assert.equal(new Set(all).size, 1)
  assert.equal(login.asked("/token").length, 2)
  // Everything that was ever used is a secret, not only the last one.
  assert.equal(signIns.secretsOf(id).length, 4)
  // Those who were refused with the same token get the same next one.
  const [one, two] = await Promise.all([credentials.renew(all[0]!), credentials.renew(all[0]!)])
  assert.ok(one === two && one !== all[0])
  assert.equal(login.asked("/token").length, 3)
  assert.deepEqual(login.mistakes, [])
  assert.deepEqual(await readdir(folder), [`mcp-${id}.json`])
})

test("the sign-in server is away or ends the sign-in", async (context) => {
  const { login, folder, web, signIns, keep, ended } = await place(context)
  login.lasts = 0
  const id = await keep()
  const { token } = signIns.credentials(id, web.url)
  login.lasts = 3600
  login.instead.set("/token", (response) => response.writeHead(503).end())
  assert.match(await why(token()), /can't renew the sign-in for this MCP server right now/)
  // The connection broke before it got there, so this works the second time.
  login.instead.set("/token", (response) => response.destroy())
  await token()
  assert.deepEqual([ended, login.mistakes], [[], []])

  login.expire()
  login.signIns[0]!.isOver = true
  const { renew } = signIns.credentials(id, web.url)
  const now = await token()
  assert.match(await why(renew(now)), /has to sign in to this MCP server again on the device\. Nothing happened/)
  assert.match(await why(token()), /has to sign in/)
  assert.deepEqual([ended, await signIns.isOver(id)], [[id], true])
  const kept = await readFile(join(folder, `mcp-${id}.json`), "utf8")
  assert.ok(!/access-|refresh-/.test(kept), kept)
  // Whatever goes on, nobody asks again and again.
  assert.equal(login.asked("/token").length, 5)
})

test("a refused sign-in is renewed, but the call isn't sent again", async (context) => {
  for (const isNew of [true, false]) {
    const { there, login, web, signIns, keep } = await place(context)
    there.isNew = isNew
    const copy = await WebCopy.start(web, LEFT, signIns.credentials(await keep(), web.url))
    await copy.tools(LEFT)
    login.expire()
    assert.match(await why(copy.use("echo", { text: "a" }, LEFT)), /sign-in for this MCP server had ended, and the device renewed it\. Nothing happened\. Try again/)
    assert.equal(there.asked("tools/call").length, 1)
    assert.match(await why(copy.use("echo", { text: "a" }, LEFT)), /You said a/)
    assert.deepEqual(there.uses, ["echo"])

    // It doesn't accept new ones either, so this ends.
    const asked = login.asked("/token").length
    there.login = Object.assign(Object.create(login), { accepts: () => false })
    for (let tries = 0; tries < 4; tries += 1) assert.match(await why(copy.use("echo", {}, LEFT)), /Nothing happened/)
    assert.equal(login.asked("/token").length, asked + 1)
    there.login = login
    // It works again later. Others than calls may be asked twice.
    context.mock.timers.enable({ apis: ["Date"], now: Date.now() + 61_000 })
    login.expire()
    await copy.tools(LEFT)
    context.mock.timers.reset()

    // The sign-in is fine, but not for this.
    there.instead.set("tools/call", (response) => response.writeHead(403, { "www-authenticate": 'Bearer error="insufficient_scope", scope="admin"' }).end())
    assert.match(await why(copy.use("echo", {}, LEFT)), /doesn't allow this here\. Nothing happened/)
    copy.end()
    assert.deepEqual(login.mistakes, [])
  }
})
