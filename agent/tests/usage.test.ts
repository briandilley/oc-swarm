// What counts of OpenCode's log when a daemon ended in the middle of an answer.

import { Effect, Stream } from "effect"
import { build } from "esbuild"
import assert from "node:assert/strict"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/usage")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/usage-test.mjs")
  await build({
    entryPoints: [here("../src/usage.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { Usage } = await load()

type Event = { type: string; data?: object }
const model = { providerID: "ai-1", id: "test-model" }
const started = [{ type: "session.execution.started" }, { type: "session.step.started", data: { model } }]
const heard = { type: "session.step.first-token" }
const tokens = { input: 10, output: 5, reasoning: 0, cache: { read: 0, write: 0 } }

async function used(events: Event[]) {
  const log = events.map((event, index) => ({ data: {}, ...event, created: index, durable: { seq: index + 1 } }))
  const opencode = {
    experimental: {
      session: {
        log: ({ after }: { after?: number }) => Stream.fromIterable(log.filter(({ durable }) => durable.seq > (after ?? 0))),
      },
    },
  }
  const { used } = await Effect.runPromise(new Usage().read(opencode as never, ["ses_1"] as never, {}))
  return used.map(({ input, unfinished, model }) => ({ input, unfinished, model }))
}

const cut = [{ input: 0, unfinished: true, model: "test-model" }]

test("an answer counts as unfinished if nothing says how it ended", async () => {
  const resumed = [{ type: "session.execution.started" }, { type: "session.execution.interrupted" }]
  assert.deepEqual(await used([...started, heard, ...resumed]), cut)
})

test("it counts once if OpenCode says so itself", async () => {
  const failed = { type: "session.step.failed", data: { error: { type: "aborted", message: "Step interrupted" } } }
  const resumed = [{ type: "session.execution.started" }, failed, { type: "session.execution.interrupted" }]
  assert.deepEqual(await used([...started, heard, ...resumed]), cut)
})

test("an answer that ended isn't unfinished", async () => {
  const ended = { type: "session.step.ended", data: { tokens, cost: 0 } }
  const all = await used([...started, heard, ended, { type: "session.execution.succeeded" }])
  assert.deepEqual(all, [{ input: 10, unfinished: false, model: "test-model" }])
})
