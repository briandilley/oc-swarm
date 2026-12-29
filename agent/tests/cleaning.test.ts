// What the server hears if a key is an ordinary word, and that no real key gets through.

import { build } from "esbuild"
import assert from "node:assert/strict"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

import type { Said } from "../src/cleaning"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/cleaning") & typeof import("../src/connections")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/cleaning-test.mjs")
  await build({
    stdin: { contents: `export * from "./cleaning"; export * from "./connections"`, resolveDir: here("../src") },
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { Cleaning, Connections } = await load()

const REAL = "sk-real-0123456789"
/** JSON writes it in another way. */
const ODD = String.raw`other"key\wxyz-wxyz`
const NUMBER = "123456789012"
const LOGIN = `gho_${"a1".repeat(18)}`
const MODEL = "qwen3-coder"
const WORDS = ["thinking", "commands", "sessions", "completed"]

function cleaning(...keys: string[]) {
  const connections = new Connections()
  const all = keys.map((key, index) => ({ id: String(index), provider: "compatible" as const, address: null, key, models: [MODEL] }))
  void connections.set(all)
  return new Cleaning(connections.redact, connections.isModel)
}
/** As the server gets it. */
const sent = (said: unknown, ...keys: string[]) => JSON.parse(JSON.stringify(cleaning(...keys).clean(said as Said)))

const session = "1f0c9a52-6f0e-4c0b-9a53-0c1c5f2f7a11"
const place = { sandbox: session, folder: session }
const used = {
  at: 1, connection: session, plan: false, model: MODEL, input: 1, output: 1, reasoning: 0, cacheRead: 0, cacheWrite: 0,
  cost: 0, unfinished: false,
}
/** One of each, without any free text that has a key. */
const MESSAGES: Said[] = [
  { type: "alive" },
  { type: "calling", ids: [session] },
  { type: "plan", id: session, signedIn: true, login: true, models: [{ id: "claude-x", name: "X" }], limitedUntil: 1, problem: null },
  { type: "plan", id: session, signedIn: true, login: true, models: [], limited: false, problem: null },
  { session, n: 1, type: "prompt", id: "msg_1", text: "Hi", message: { from: "Look", text: "Hi" }, files: [{ name: "a.png", bytes: 1, picture: "shown" }] },
  { session, n: 2, type: "title", title: "Hello" },
  { session, n: 3, type: "started", after: ["sleep 1"] },
  { session, n: 4, type: "thinking", id: "thinking-msg_2-0", text: "Hm" },
  { session, n: 5, type: "text", id: "text-msg_2-1", text: "Yes" },
  { session, n: 6, type: "tool", id: "msg_2-call_1", name: "subagent", follows: ["thinking-msg_2-0", "text-msg_2-1"] },
  { session, n: 7, type: "input", id: "msg_2-call_1", input: { command: "ls", count: 3 } },
  { session, n: 8, type: "result", id: "msg_2-call_1", failed: false, text: "a" },
  { session, n: 9, type: "retry", problem: "Busy", pictures: true },
  { session, n: 10, type: "ended", stopped: true },
  { session, n: 11, type: "dropped", id: "msg_3" },
  { session, type: "writing", texts: [{ id: "thinking-msg_2-0", text: "H" }] },
  { session, type: "more", id: "thinking-msg_2-0", text: "m" },
  { session, type: "asks", id: "per_1", tool: "msg_2-call_1", name: "shell", input: { command: "ls" }, similar: ["ls *"], subagent: true },
  { session, type: "settled", id: "per_1", answer: "session", reason: "Fine" },
  { session, type: "asking", ids: ["per_1"] },
  { session, type: "helping", helping: true },
  { session, type: "commands", commands: [{ id: "sh_1", command: "sleep 1", onPurpose: true }], daemon: session, outOfMemory: false },
  { session, type: "restarted", outOfMemory: true },
  { session, type: "synced" },
  { session, type: "lost" },
  { session, type: "used" },
  { session, type: "copied" },
  { session, type: "call-over", id: session },
  {
    session, type: "call", id: session, device: session, server: session, tool: "list_commands", call: "msg_2-call_1",
    name: "shared_notes_list_sessions", input: { page: 1 }, subagent: false,
  },
  { sessions: [{ id: session, ...place, connection: session, plan: false, model: MODEL, created: 1, updated: 2, working: true }] },
  { claude: true, claudePlans: [session], chatgpt: [session] },
  { missing: ["msg_1"], last: 3 },
  { counted: { ses_1: 4 }, used: [used], worked: [{ from: 1, to: 2 }], tools: [{ at: 1, result: "refused" }], more: false },
  { files: [{ path: "a.txt", kind: "changed", added: 1, removed: 0, patch: "+a", note: "" }], more: 0, ignored: 0 },
  { confirmed: true },
]

test("everything but free text arrives as it was, although keys are ordinary words", () => {
  // Also a model's name, which many use as the key.
  for (const said of MESSAGES) assert.deepEqual(sent(said, ...WORDS, MODEL), JSON.parse(JSON.stringify(said)))
})

test("ordinary words still disappear from free text", () => {
  for (const word of WORDS) {
    assert.equal(sent({ session, n: 1, type: "text", id: "text-msg_1-0", text: `Now ${word}.` }, word).text, "Now [key removed].")
    // An agent chose all of this, so nothing in it is one of our own fields or types.
    const { input } = sent({ session, n: 1, type: "input", id: "msg_1-1", input: { type: word, [word]: [word] } }, word)
    assert.deepEqual(input, { type: "[key removed]", "[key removed]": ["[key removed]"] })
  }
})

test("a real key gets nowhere, whatever has it", () => {
  /** Puts this in place of each text, one at a time. */
  function* planted(value: unknown, key: string): Generator<unknown> {
    if (typeof value === "string") {
      yield key
      yield `${value}-${key}`
      yield `${value} ${JSON.stringify({ key })}`
    } else if (Array.isArray(value)) {
      for (const [at, one] of value.entries()) for (const other of planted(one, key)) yield value.with(at, other)
    } else if (typeof value === "object" && value !== null) {
      for (const [name, one] of Object.entries(value)) for (const other of planted(one, key)) yield { ...value, [name]: other }
      yield { ...value, [key]: 1 }
      yield { ...value, unheard: { of: [key] } }
    }
  }
  let count = 0
  for (const key of [REAL, ODD, LOGIN])
    for (const said of MESSAGES)
      for (const one of planted(said, key)) {
        const { device, server, tool, name, ...rest } = sent(one, REAL, ODD)
        // The server gave the daemon these four of a call, and nothing else can be in them.
        const text = JSON.stringify("type" in said && said.type === "call" ? rest : { device, server, tool, name, ...rest })
        for (const part of [key, JSON.stringify(key).slice(1, -1), key.slice(9)]) assert.ok(!text.includes(part), text)
        count++
      }
  assert.ok(count > 1000)
})

test("a key can be a number, and half a character never leaves", () => {
  const input = { [`a${NUMBER}`]: Number(NUMBER), b: 12, c: "\ud83d" }
  const said = sent({ session, n: Number(NUMBER), type: "input", id: "msg_1-1", input }, NUMBER)
  assert.deepEqual(said, { session, n: Number(NUMBER), type: "input", id: "msg_1-1", input: { "a[key removed]": "[key removed]", b: 12, c: "\ufffd" } })
})

test("finds a key anywhere in what an agent wants to send elsewhere", () => {
  const { finds } = cleaning("password", ODD, NUMBER)
  for (const input of [
    "The password",
    { password: 1 },
    { all: [{ deep: `x${ODD}` }] },
    { json: JSON.stringify({ key: ODD }) },
    { count: Number(NUMBER) },
    { login: LOGIN },
  ])
    assert.ok(finds(input), JSON.stringify(input))
  assert.ok(!finds({ url: "https://example.com", count: 3, none: null, all: [true, "pass word"] }))
})
