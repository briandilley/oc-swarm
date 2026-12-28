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

test("a message from another agent isn't the person's prompt", () => {
  const text = "[Message 1 from another agent of your plan.]\n\nUse 1f3a.\n\n[End of message 1]"
  const { items } = add(EMPTY, [
    { type: "prompt", id: "one", text, message: { from: "Fix the parser", text: "Use 1f3a." } },
    // Only the server and the daemon say who wrote something, and never the text.
    { type: "prompt", id: "two", text },
  ])
  assert.deepEqual(
    items.map((item) => item.kind === "prompt" && [item.text, item.from]),
    [
      ["Use 1f3a.", "Fix the parser"],
      [text, undefined],
    ],
  )
})
