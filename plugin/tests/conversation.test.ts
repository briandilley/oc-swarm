import assert from "node:assert/strict"
import { test } from "node:test"

import { add, EMPTY, type Entry, inLineAt, isEarly } from "../src/conversation.ts"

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

test("a text stands above the tools that came after its start, also if it ended later", () => {
  const ids = (...entries: Entry[]) => add(EMPTY, entries).items.map(({ id }) => id)
  const tool = (id: string, ...follows: string[]): Entry => ({ type: "tool", id, name: "read", follows })
  const text = (id: string): Entry => ({ type: "text", id, text: id })
  const thinking: Entry = { type: "thinking", id: "thinking-1", text: "Hm" }
  assert.deepEqual(
    ids(text("text-0"), tool("a", "thinking-1", "text-1"), tool("b", "thinking-1", "text-1"), thinking, text("text-1"), text("text-2")),
    ["text-0", "thinking-1", "text-1", "a", "b", "text-2"],
  )
  // While it is written, too.
  assert.deepEqual(ids(tool("a", "text-1"), { type: "writing", texts: [{ id: "text-1", text: "Now" }] }), ["text-1", "a"])
  // An older daemon doesn't say it.
  assert.deepEqual(ids({ type: "tool", id: "a", name: "read" }, text("text-1")), ["a", "text-1"])

  const early = (...entries: Entry[]) => {
    const all = add(EMPTY, entries)
    return all.items.filter((item) => isEarly(all, item)).map(({ id }) => id)
  }
  assert.deepEqual(early({ type: "started" }, tool("a", "text-1"), tool("b")), ["a"])
  assert.deepEqual(early({ type: "started" }, tool("a", "text-1"), text("text-1")), [])
  // The agent was stopped, so nothing is missing any more.
  assert.deepEqual(early({ type: "started" }, tool("a", "text-1"), { type: "ended" }), [])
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

test("a session shows its place in line until it has its turn", () => {
  const places = (...entries: Entry[]) => {
    let all = EMPTY
    return entries.map((entry) => (all = add(all, [entry])).place)
  }
  const line = (place: number): Entry => ({ type: "line", place })
  const text: Entry = { type: "text", id: "t", text: "Meanwhile" }
  assert.deepEqual(places(line(2), text, line(1), line(0)), [2, 2, 1, 0])
  // Older servers don't say it, and nobody waits after the end.
  assert.deepEqual(places({ type: "writing", texts: [], place: 3 }, { type: "writing", texts: [] }), [3, 0])
  assert.deepEqual(places(line(1), { type: "ended", number: 4 }), [1, 0])
  // The server says so while there is room, and not much longer.
  const whys: Entry[] = [{ ...line(1), limited: true } as Entry, line(1), { type: "writing", texts: [], place: 2, limited: true }, line(0)]
  let all = EMPTY
  const shown = whys.map((entry) => {
    all = add(all, [entry])
    return all.place ? inLineAt(all.place, all.limited) : ""
  })
  const why = "Waiting because of your limit for this model"
  assert.deepEqual(shown, [why, "Waiting for a free place (1st)", why, ""])
  const said = [1, 2, 3, 4, 11, 12, 13, 21, 111].map((place) => inLineAt(place, false).match(/\((.*)\)/)![1])
  assert.deepEqual(said, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "111th"])
})
