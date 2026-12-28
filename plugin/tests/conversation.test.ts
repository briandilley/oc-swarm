import assert from "node:assert/strict"
import { test } from "node:test"

import { add, EMPTY, type Entry, inLineAt } from "../src/conversation.ts"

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
