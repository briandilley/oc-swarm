import assert from "node:assert/strict"
import { test } from "node:test"

import { add, EMPTY, type Entry } from "../src/conversation.ts"

test("a prompt that an agent had read before a restore shows once, where it was read", () => {
  const entries: Entry[] = [
    { type: "prompt", id: "one", text: "First" },
    { type: "dropped", id: "one" },
    { type: "prompt", id: "two", text: "Second" },
    { type: "prompt", id: "one", text: "First" },
  ]
  const { items } = add(EMPTY, entries)
  assert.deepEqual(
    items.map((item) => item.kind === "prompt" && [item.text, item.dropped]),
    [
      ["Second", undefined],
      ["First", undefined],
    ],
  )
})
