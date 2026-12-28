// When OpenCode has to load the shared tools again. A stand-in for it counts that.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect } from "effect"
import { build } from "esbuild"
import assert from "node:assert/strict"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/shared")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/shared-test.mjs")
  await build({
    entryPoints: [here("../src/shared.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { Shared } = await load()

const tool = (name: string, description = "Opens a page") => ({
  name,
  description,
  input: { type: "object", properties: {} },
  device: "laptop",
  server: "browser",
  tool: "open",
})

/** Runs this with a stand-in for OpenCode in one place, which says how often it loaded and what. */
async function loading(
  location: { workspaceID: string; directory?: string },
  check: (loadsAfter: (tools: object[]) => Effect.Effect<number>, names: () => string[]) => Effect.Effect<void>,
) {
  const shared = new Shared(() => false)
  let loads = 0
  let names: string[] = []
  let transform: (editor: { add: (tool: { name: string }) => void }) => void = () => {}
  const reload = () =>
    Effect.sync(() => {
      loads++
      names = []
      transform({ add: ({ name }) => names.push(name) })
    })
  const context = {
    location,
    tool: { transform: (given: typeof transform) => Effect.sync(() => void (transform = given)), reload },
  } as unknown as Parameters<Plugin["effect"]>[0]

  const work = Effect.gen(function* () {
    yield* shared.plugin.effect(context)
    const loadsAfter = Effect.fnUntraced(function* (tools: object[]) {
      yield* shared.set(tools as Parameters<typeof shared.set>[0])
      return loads
    })
    yield* check(loadsAfter, () => names)
  })
  await Effect.runPromise(Effect.scoped(work))
}

test("OpenCode only loads the tools again if they are others than before", () =>
  loading({ workspaceID: "wrk_1" }, Effect.fnUntraced(function* (loadsAfter, names) {
    // Nobody shares anything, however often the server says so.
    assert.equal(yield* loadsAfter([]), 0)
    assert.equal(yield* loadsAfter([]), 0)

    assert.equal(yield* loadsAfter([tool("shared_browser_open")]), 1)
    assert.deepEqual(names(), ["shared_browser_open"])
    assert.equal(yield* loadsAfter([tool("shared_browser_open")]), 1)
    assert.equal(yield* loadsAfter([tool("shared_browser_open", "Does something else")]), 2)
    // The same for agents, but the calls go to another device.
    const elsewhere = { ...tool("shared_browser_open", "Does something else"), device: "phone" }
    assert.equal(yield* loadsAfter([elsewhere]), 3)

    assert.equal(yield* loadsAfter([]), 4)
    assert.deepEqual(names(), [])
    assert.equal(yield* loadsAfter([]), 4)
  })))

test("only sessions of a plan get the tools for writing to its other agents", async () => {
  const [one, other] = ["1f0c9a52-6f0e-4c0b-9a53-0c1c5f2f7a11", "2a7d3b64-7a1f-4d1c-8b64-1d2d6a3a8b22"]
  const places = [
    { sandbox: "1", folder: one },
    { sandbox: "2", folder: null },
  ]
  const tools = [tool("shared_browser_open"), { ...tool("team_send"), places }]
  for (const [workspaceID, directory, has] of [
    ["wrk_1", `/workspace/${one}`, true],
    ["wrk_1", `/workspace/${other}`, false],
    ["wrk_1", "/workspace", false],
    ["wrk_2", "/workspace", true],
    ["wrk_3", "/workspace", false],
  ] as const)
    await loading({ workspaceID, directory }, Effect.fnUntraced(function* (loadsAfter, names) {
      assert.equal(yield* loadsAfter(tools), 1)
      assert.deepEqual(names(), has ? ["shared_browser_open", "team_send"] : ["shared_browser_open"])
    }))
})

test("a call with a key in it goes nowhere, and the agent hears why", async () => {
  const asked: unknown[] = []
  const shared = new Shared((input) => {
    asked.push(input)
    return true
  })
  type Added = { execute: (input: unknown, context: object) => Effect.Effect<unknown, Error> }
  let added: Added | undefined
  const context = {
    location: { workspaceID: "wrk_1" },
    tool: {
      transform: (change: (editor: { add: (tool: Added) => void }) => void) => Effect.sync(() => change({ add: (tool) => (added = tool) })),
      reload: () => Effect.void,
    },
  } as unknown as Parameters<Plugin["effect"]>[0]
  await Effect.runPromise(shared.set([tool("shared_browser_open")]))
  await Effect.runPromise(Effect.scoped(shared.plugin.effect(context)))
  assert.ok(added)
  // Nobody has started it, so it would wait for ever if it went on.
  const error = await Effect.runPromise(Effect.flip(added.execute({ text: "password" }, {})))
  assert.deepEqual(asked, [{ text: "password" }])
  assert.match(error.message, /^Nothing happened, because this has an AI key .* Leave it out and try again\./)
  assert.deepEqual(shared.calls(), [])
})
