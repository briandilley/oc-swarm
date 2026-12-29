// What the server keeps of a reply whose texts only end after its tools.

import { build } from "esbuild"
import assert from "node:assert/strict"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

/** Node can't read the daemon's files as they are. */
async function load(): Promise<typeof import("../src/entries")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/entries-test.mjs")
  await build({
    entryPoints: [here("../src/entries.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { keepOpen, toEntry } = await load()

/** What OpenCode's log says, one after the other. */
function kept(...log: [type: string, data: object][]) {
  const open = new Set<string>()
  return log.flatMap(([type, data]) => {
    const event = { type, data: { assistantMessageID: "msg_1", ...data } } as unknown as Parameters<typeof toEntry>[0]
    keepOpen(open, event)
    return toEntry(event, (text) => text, undefined, open) ?? []
  })
}
const tool = { type: "tool", id: "msg_1-a", name: "read" }

test("each text that a tool follows gets an entry, also an empty thought", () => {
  const entries = kept(
    ["session.reasoning.started", { ordinal: 0 }],
    ["session.text.started", { ordinal: 0 }],
    ["session.tool.input.started", { id: "a", name: "read" }],
    ["session.text.ended", { ordinal: 0, text: "Looking" }],
    ["session.reasoning.ended", { ordinal: 0, text: "" }],
  )
  assert.deepEqual(entries, [
    { ...tool, follows: ["thinking-msg_1-0", "text-msg_1-0"] },
    { type: "text", id: "text-msg_1-0", text: "Looking" },
    { type: "thinking", id: "thinking-msg_1-0", text: "" },
  ])
})

test("a tool follows nothing that the agent gave up on", () => {
  for (const [type, data] of [
    ["session.retry.scheduled", { error: { message: "Busy" } }],
    ["session.execution.started", {}],
  ] as [string, object][]) {
    const entries = kept(["session.text.started", { ordinal: 0 }], [type, data], ["session.tool.input.started", { id: "a", name: "read" }])
    assert.deepEqual(entries.at(-1), tool)
  }
})
