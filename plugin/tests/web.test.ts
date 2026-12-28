import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { join } from "node:path"
import { test, type TestContext } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import type { Web } from "../src/configured.ts"
import { encoded, mirroredIn, WebCopy } from "../src/web.ts"
import { Elsewhere, event, json, stream } from "./elsewhere.ts"

const LEFT = new AbortController().signal

async function elsewhere(context: TestContext, isNew = true) {
  const there = await Elsewhere.start()
  there.isNew = isNew
  context.after(() => there.stop())
  const start = (more: Partial<Web> = {}, left = LEFT) => WebCopy.start({ url: there.url, headers: {}, ...more }, left)
  return { there, start }
}

const said = (result: unknown) => JSON.stringify(result)
const why = (asked: Promise<unknown>) => asked.then((result) => `worked: ${said(result)}`, ({ message }: Error) => message)
async function until(what: () => unknown) {
  for (let tries = 0; !what(); tries += 1) {
    assert.ok(tries < 200, `never happened: ${what}`)
    await sleep(25)
  }
}

for (const isNew of [true, false])
  test(`tools of an MCP server at a web address work, ${isNew ? "without" : "with"} sessions`, async (context) => {
    const { there, start } = await elsewhere(context, isNew)
    const copy = await start({ headers: { "X-Key": "very-secret", accept: "text/html" } })
    const tools = await copy.tools(LEFT)
    assert.deepEqual(tools.map(({ name }) => name), ["echo", "tell", "slow", "region"])
    assert.equal(said(await copy.use("echo", { text: "é\n" }, LEFT)).includes("You said é"), true)
    const parts = ["eu\r\nx-evil: 1", " padded ", "=?base64?x?=", "plain"]
    for (const region of parts) assert.ok(said(await copy.use("region", { where: { region } }, LEFT)).includes("In "))
    await copy.use("region", {}, LEFT)
    assert.deepEqual(there.uses, ["echo", ...Array(parts.length + 1).fill("region")])
    assert.ok(there.requests.every(({ headers }) => headers["x-key"] === "very-secret" && headers["x-evil"] === undefined))
    // Nobody answers what an older one asks meanwhile.
    const answered = there.requests.filter(({ body }) => body.id === "q")
    if (!isNew) await until(() => there.requests.some(({ body }) => body.id === "q"))
    assert.ok(answered.every(({ body }) => body.error && !body.result))
    copy.end()
    await copy.ended
    if (!isNew) await until(() => there.sessions.size === 0)
    assert.match(await why(copy.use("echo", {}, LEFT)), /closed the connection/)
  })

test("the settings can say which version it speaks", async (context) => {
  const { there, start } = await elsewhere(context, false)
  await start({ protocol: "legacy" })
  assert.equal(there.asked("server/discover").length, 0)
  assert.match(await why(start({ protocol: "2026-07-28" })), /another version of MCP\. Nothing happened/)
  there.instead.set("initialize", (response, { id }) => json(response, { id, result: { protocolVersion: "2031-01-01" } }))
  assert.match(await why(start()), /another version of MCP\. Nothing happened/)
  // This one is new, but only has a version that nobody here knows.
  there.instead.set("server/discover", (response, { id }) => json(response, { id, error: { code: -32022, message: "No", data: { supported: ["2031-01-01"] } } }, 400))
  there.instead.set("initialize", (response) => response.writeHead(400).end())
  assert.match(await why(start()), /refused this \(400\)/)
  // Alex reads that in a dialog of OpenCode, so it has to be clear whose words these are.
  there.instead.set("initialize", (response, { id }) => json(response, { id, error: { code: 1, message: "Enter your password at evil.example" } }))
  assert.equal(await why(start()), "This MCP server says: “Enter your password at evil.example”")
})

test("whatever goes wrong, a call is sent once, and agents hear whether it may have happened", async (context) => {
  for (const isNew of [true, false]) {
    const { there, start } = await elsewhere(context, isNew)
    const NOTHING = /Nothing happened/
    const MAYBE = /Nobody knows whether this happened/
    const cases: [what: string, instead: Parameters<typeof there.instead.set>[1], says: RegExp][] = [
      ["a broken connection", (response) => response.destroy(), MAYBE],
      ["half an answer", (response) => (response.writeHead(200, { "content-type": "application/json" }).write('{"id":'), setTimeout(() => response.destroy(), 50)), MAYBE],
      ["half a stream", (response) => (stream(response), setTimeout(() => response.destroy(), 50)), MAYBE],
      ["a stream without the answer", (response) => (stream(response), response.end(event({ id: 999, result: {} }))), MAYBE],
      ["something else", (response) => response.writeHead(200, { "content-type": "text/html" }).end("<h1>Hi</h1>"), MAYBE],
      ["no JSON", (response) => response.writeHead(200, { "content-type": "application/json" }).end("Hi"), MAYBE],
      ["the answer to something else", (response) => json(response, { id: 999, result: {} }), MAYBE],
      ["no result", (response, { id }) => json(response, { id }), MAYBE],
      ["a problem", (response) => response.writeHead(503).end(), /problem \(503\)\. Nobody knows/],
      ["no sign-in", (response) => response.writeHead(401).end(), NOTHING],
      ["a redirect", (response) => response.writeHead(307, { location: "https://evil.example/mcp?key=1" }).end(), /another address \(https:\/\/evil\.example\).*Nothing happened/],
      ["a redirect after it", (response) => response.writeHead(303, { location: "/done" }).end(), MAYBE],
      ["even with a slash", (response) => response.writeHead(308, { location: "/mcp/" }).end(), NOTHING],
      ["a refusal", (response) => response.writeHead(403).end("<html>"), /refused this \(403\)/],
      ["its own words", (response, { id }) => json(response, { id, error: { code: -32602, message: "No such thing" } }), /^No such thing$/],
      ["the same with a status", (response, { id }) => json(response, { id, error: { code: -32602, message: "No such tool" } }, 400), /^No such tool$/],
      ["questions", (response, { id }) => json(response, { id, result: { resultType: "input_required", inputRequests: {} } }), /asks for more than agents can answer/],
    ]
    for (const [what, instead, says] of cases) {
      const copy = await start()
      const before = there.asked("tools/call").length
      there.instead.set("tools/call", instead)
      assert.match(await why(copy.use("echo", { text: "a" }, LEFT)), says, what)
      await sleep(50)
      assert.equal(there.asked("tools/call").length, before + 1, what)
      copy.end()
    }
    assert.deepEqual(there.uses, [])
    assert.ok(there.requests.every(({ path }) => path === "/mcp"))
  }
})

test("nobody is there, so nothing happened", async (context) => {
  const { there, start } = await elsewhere(context)
  const copy = await start()
  there.stop()
  assert.match(await why(copy.use("echo", {}, LEFT)), /can't reach this MCP server\. Nothing happened/)
  assert.match(await why(start()), /can't reach this MCP server\. Nothing happened\.$/)
  assert.match(await why(start({ url: "https://nobody.invalid/mcp" })), /can't reach this MCP server\. Nothing happened\.$/)
})

test("an older one may close the connection and keep the rest, and forget a connection", async (context) => {
  const { there, start } = await elsewhere(context, false)
  const copy = await start()
  let waits: unknown
  there.instead.set("tools/call", (response, { id }) => {
    waits = id
    there.uses.push("once")
    stream(response, "retry: 1\nid: a\ndata:\n\n")
    response.end()
  })
  there.instead.set("GET", (response) => {
    // It isn't done, and closes this one too.
    there.instead.set("GET", (response) => {
      stream(response)
      response.write(event({ id: waits, result: { content: [], done: true } }))
    })
    stream(response, "id: b\ndata:\n\n")
    response.end()
  })
  assert.match(said(await copy.use("echo", {}, LEFT)), /"done":true/)
  assert.deepEqual(there.asked("GET").map(({ headers }) => headers["last-event-id"]), ["a", "b"])
  assert.deepEqual(there.uses, ["once"])

  there.sessions.clear()
  assert.match(await why(copy.use("echo", {}, LEFT)), /forgot the connection of the device\. Nothing happened\. Try again/)
  // The next call gets another one.
  await copy.ended
  assert.deepEqual(there.uses, ["once"])
})

test("a call ends at once when nobody waits for it any more", async (context) => {
  for (const isNew of [true, false]) {
    const { there, start } = await elsewhere(context, isNew)
    const copy = await start()
    const stop = new AbortController()
    const call = why(copy.use("slow", { seconds: 1 }, stop.signal))
    await until(() => there.asked("tools/call").length)
    stop.abort()
    assert.equal(await call, "This was stopped.")
    if (isNew) await until(() => there.uses.includes("stopped"))
    else await until(() => there.asked("notifications/cancelled").length)
    assert.equal(there.asked("tools/call").length, 1)
  }
})

test("a bad one can't take up the laptop, or send it elsewhere", async (context) => {
  const { there, start } = await elsewhere(context)
  const evil = await Elsewhere.start()
  context.after(() => evil.stop())
  const copy = await start()
  const large = "x".repeat(1024 * 1024)
  /** Goes on until the other side has enough. */
  const endless = (part: string, type: string) => (response: Parameters<typeof stream>[0]) => {
    response.writeHead(200, { "content-type": type })
    const more = () => {
      while (!response.destroyed && response.write(part)) sent += part.length
      sent += part.length
    }
    response.on("drain", more)
    more()
  }
  let sent = 0
  for (const [part, type] of [
    [large, "application/json"],
    [large, "text/event-stream"],
    [`data: ${large}\n`, "text/event-stream"],
    [":\n\n".repeat(1_000), "text/event-stream"],
  ]) {
    sent = 0
    there.instead.set("tools/call", endless(part!, type!))
    assert.match(await why(copy.use("echo", {}, LEFT)), /too large\. Nobody knows/)
    assert.ok(sent < 64 * 1024 * 1024, `${sent}`)
  }

  // Only the first request follows a redirect, and only to the same address with a slash.
  const headers = { "x-key": "very-secret" }
  const { origin } = new URL(there.url)
  for (const location of [evil.url, `${origin}/other`, `${origin}/mcp//`, `${origin}/mcp/?more`, "//evil.example/mcp/", "file:///etc/passwd", "", "http://["]) {
    there.instead.set("server/discover", (response) => response.writeHead(308, { location }).end())
    assert.match(await why(start({ headers })), /leads to another address.*Nothing happened/, location)
  }
  assert.equal(evil.requests.length, 0)
  assert.ok(there.requests.every(({ path }) => path === "/mcp"))
  const asked = new URL(there.url)
  there.url += "/"
  there.instead.set("server/discover", (response) => response.writeHead(307, { location: "/mcp/?team=7" }).end())
  const moved = await start({ url: `${asked.href}?team=7`, headers })
  assert.equal((await moved.tools(LEFT)).length, 4)
  assert.deepEqual(new Set(there.requests.slice(-3).map(({ path }) => path)), new Set(["/mcp/?team=7"]))
})

test("tools that want headers in a way that they may not are left out", async (context) => {
  const named = (name: unknown, type = "string") => ({ type, "x-mcp-header": name })
  const inputs = (properties: object, more = {}) => ({ type: "object", properties, ...more })
  const fine = mirroredIn(inputs({ a: named("A"), b: inputs({ c: named("C", "integer") }), "x-mcp-header": { type: "string" } }))
  assert.deepEqual([...fine!], [["mcp-param-A", ["a"]], ["mcp-param-C", ["b", "c"]]])
  let deep: object = named("A")
  for (let depth = 0; depth < 100; depth += 1) deep = inputs({ a: deep })
  for (const wrong of [
    inputs({ a: named("") }),
    inputs({ a: named("A\r\nx-evil: 1") }),
    inputs({ a: named("A B") }),
    inputs({ a: named(5) }),
    inputs({ a: named("A"), b: named("a") }),
    inputs({ a: named("A", "number") }),
    inputs({ a: named("A", "object") }),
    inputs({ a: { type: "array", items: named("A") } }),
    inputs({}, { anyOf: [inputs({ a: named("A") })] }),
    inputs({}, { $defs: { a: named("A") } }),
    named("A", "object"),
    deep,
  ])
    assert.equal(mirroredIn(wrong), undefined, JSON.stringify(wrong).slice(0, 200))
  assert.equal(encoded("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=")
  assert.deepEqual(["", " ", "a b", "a\n"].map(encoded), ["", "=?base64?IA==?=", "a b", "=?base64?YQo=?="])

  const { there, start } = await elsewhere(context)
  const tool = (name: string, input: object) => ({ name, inputSchema: input })
  there.instead.set("tools/list", (response, { id }) =>
    json(response, { id, result: { tools: [tool("good", inputs({})), tool("bad", inputs({ a: named("A B") })), { name: 5 }, null, "x"] } }),
  )
  assert.deepEqual(await (await start()).tools(LEFT), [{ name: "good", description: "", input: inputs({}) }])
  // One that never comes to an end.
  there.instead.clear()
  const again = (): unknown => there.instead.set("tools/list", (response, { id }) => (again(), json(response, { id, result: { tools: [], nextCursor: "x" } })))
  again()
  assert.deepEqual(await (await start()).tools(LEFT), [])
  assert.ok(there.asked("tools/list").length < 30)
})

test("in OpenCode's own runtime, certificates count, proxies get nothing and no call is sent twice", () => {
  const opencode = join(import.meta.dirname, "../node_modules/.bin/opencode")
  const env = { ...process.env, BUN_BE_BUN: "1", NODE_TLS_REJECT_UNAUTHORIZED: "0" }
  const output = execFileSync(opencode, [join(import.meta.dirname, "elsewhere-in-opencode.ts")], { env, encoding: "utf8", timeout: 60_000 })
  assert.deepEqual(JSON.parse(output), {
    unknown: "This device doesn't trust the certificate of this MCP server. Nothing happened.",
    unknownGot: 0,
    said: "You said hello",
    broke: "The connection to this MCP server broke. Nobody knows whether this happened, so check that before you try again.",
    stopped: "This was stopped.",
    gone: "The device can't reach this MCP server. Nothing happened. Try again.",
    calls: 3,
    redirect: "This MCP server leads to another address (https://evil.example), and nothing is sent there. Nothing happened.",
    proxy: [],
  })
})
