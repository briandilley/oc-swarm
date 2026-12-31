import assert from "node:assert/strict"
import { test } from "node:test"

import { add, answerOf, changeOf, EMPTY, type Entry, inLineAt, isEarly, notRun, wakingOf, whatRan } from "../src/conversation.ts"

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
})

test("a tool waits for a text that began before it, but never longer than its reply", () => {
  const tool: Entry = { type: "tool", id: "msg_1-a", name: "read", follows: ["thinking-msg_1-0", "text-msg_1-0"] }
  const text = (id: string, text = id): Entry => ({ type: "text", id, text })
  const thought = (text: string): Entry => ({ type: "thinking", id: "thinking-msg_1-0", text })
  const result: Entry = { type: "result", id: "msg_1-a", failed: false, text: "a" }
  /** What is there, and with a ? what still waits. */
  const shown = (...entries: Entry[]) => {
    const all = add(EMPTY, [{ type: "started" }, tool, ...entries])
    return all.items.filter(({ kind }) => kind !== "retry").map((item) => `${item.id}${isEarly(all, item) ? "?" : ""}`)
  }
  const said = text("text-msg_1-0")
  assert.deepEqual(shown(), ["msg_1-a?"])
  assert.deepEqual(shown(said), ["text-msg_1-0", "msg_1-a?"])
  assert.deepEqual(shown(said, thought("Hm")), ["text-msg_1-0", "thinking-msg_1-0", "msg_1-a"])
  // Another tool of the same reply changes nothing.
  assert.deepEqual(shown({ ...tool, id: "msg_1-b" }), ["msg_1-a?", "msg_1-b?"])

  // An empty thought ends after the tool. Nobody sees it, and the tool only waits for the other one.
  assert.deepEqual(shown(thought("")), ["msg_1-a?"])
  assert.deepEqual(shown(said, thought("")), ["text-msg_1-0", "msg_1-a"])

  // All of these come after the reply, so what is missing never comes.
  assert.deepEqual(shown({ type: "retry", problem: "Busy" }), ["msg_1-a"])
  assert.deepEqual(shown({ type: "retry", problem: "Busy" }, text("text-msg_2-0")), ["msg_1-a", "text-msg_2-0"])
  assert.deepEqual(shown(text("text-msg_2-0")), ["msg_1-a", "text-msg_2-0"])
  assert.deepEqual(shown({ ...tool, id: "msg_2-a", follows: ["text-msg_2-0"] }), ["msg_1-a", "msg_2-a?"])
  assert.deepEqual(shown({ type: "started" }), ["msg_1-a"])
  assert.deepEqual(shown({ type: "ended" }), ["msg_1-a"])

  // Tools begin before their reply is over. So a stored text may come after the result, but one from now is known.
  assert.deepEqual(shown(result), ["msg_1-a?"])
  assert.deepEqual(shown(result, thought(""), said), ["text-msg_1-0", "msg_1-a"])
  assert.deepEqual(shown({ type: "ready" }, result), ["msg_1-a"])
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

test("a tool that ran without asking is marked, also if the mark came first", () => {
  const tool: Entry = { type: "tool", id: "a", name: "shell" }
  const mark: Entry = { type: "unasked", id: "per_1", name: "shell", subagent: false, tool: "a" }
  for (const entries of [[tool, mark], [mark, tool]]) {
    const all = add(EMPTY, entries)
    assert.deepEqual(all.items, [{ kind: "tool", id: "a", name: "shell", asked: undefined, unasked: "per_1" }])
    // Not if it didn't run after all, such as because its owner stopped the agent.
    const [stopped] = add(all, [{ type: "settled", id: "per_1", answer: "none" }]).items
    assert.equal(stopped?.kind === "tool" && stopped.unasked, undefined)
  }
  assert.deepEqual(add(EMPTY, [mark, { type: "settled", id: "per_1", answer: "none" }]).items, [])
})

test("what a subagent ran without asking shows with all that was kept of it", () => {
  const ran = (more: object) => {
    const entry = { type: "unasked", id: "per_1", name: "shell", subagent: true, ...more } as Entry
    const [item] = add(EMPTY, [entry]).items
    assert.ok(item?.kind === "unasked" && !item.tool)
    return item
  }
  assert.deepEqual(whatRan(ran({ input: { command: "ls", timeout: 1 } })), [
    ["command", "ls"],
    ["timeout", "1"],
  ])
  // The server counts characters, and some take two places here.
  assert.deepEqual(whatRan(ran({ start: "😀😀", length: 5 })), [["command", "😀😀\n[3 more characters weren't kept]"]])
  assert.deepEqual(whatRan(ran({ start: "ls", length: 2 })), [["command", "ls"]])
  assert.deepEqual(whatRan(ran({ name: "read", start: "{}", length: 2 })), [["input", "{}"]])
  assert.deepEqual(whatRan(ran({})), [])
  const reason = "This is too long."
  const [refused] = add({ ...EMPTY, items: [ran({ input: {} })] }, [{ type: "settled", id: "per_1", answer: "refuse", reason }]).items
  assert.ok(refused?.kind === "unasked" && refused.settled)
  assert.equal(notRun(refused.settled), "Didn't run: This is too long.")
})

test("a conversation says that the sandbox was asleep, and what ended there", () => {
  const ended = "These ended when it fell asleep: node, a\u202eb."
  const entries = [{ type: "woke", since: "2026-12-30T12:00:00Z", ended, number: 1 }, { type: "woke", ended: 5, number: 2 }] as unknown as Entry[]
  const { items, working } = add(EMPTY, entries)
  assert.equal(working, false)
  const [slept, quiet] = items
  assert.ok(slept?.kind === "woke" && quiet?.kind === "woke")
  const says = "Your sandbox was asleep. It wakes up first, and then the agent starts by itself."
  assert.equal(wakingOf(slept), `${says} These ended when it fell asleep: node, a⟨U+202E⟩b.`)
  assert.equal(wakingOf(quiet), says)
})

test("a change of whether the agent asks says who chose it, and what it answered", () => {
  const asks: Entry = { type: "asks", id: "per_1", tool: "a", name: "shell", input: {}, similar: [], subagent: false }
  const changed: Entry = { type: "without-asking", on: true, by: "owner", device: "Laptop", at: "2026-12-30T12:00:00Z", number: 2 }
  const { items } = add(EMPTY, [asks, changed, { type: "settled", id: "per_1", answer: "once", bySetting: true }])
  const [question, change] = items
  assert.ok(question?.kind === "question" && question.settled && change?.kind === "without-asking")
  assert.equal(answerOf(question.settled), "Allowed when you chose to work without asking")
  assert.equal(changeOf(change), "From now on, the agent works without asking. You chose that on “Laptop”.")
  assert.equal(changeOf({ ...change, on: false, device: "" }), "From now on, the agent asks before each command. You chose that.")
  assert.match(changeOf({ ...change, on: false, by: "administrator" }), /each command\. An administrator turned off/)
  assert.match(changeOf({ ...change, on: false, by: "unread" }), /each command\. You haven't read yet/)
  assert.match(changeOf({ ...change, by: "plan" }), /You chose that in its plan\.$/)
  assert.match(changeOf({ ...change, by: "bot" }), /without asking\. You chose that on the bot's page\.$/)
  assert.match(changeOf({ ...change, by: "default" }), /without asking\. You chose that for all new sessions\.$/)
  // Something else that a newer server knows.
  assert.equal(changeOf({ ...change, by: "clock" }), "From now on, the agent works without asking.")
})
