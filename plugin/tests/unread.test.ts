// Where keys go when a question of a remote agent has just come, with a stand-in for OpenCode's terminal.
// `remote.test.ts` has a real one.

import assert from "node:assert/strict"
import { beforeEach, mock, test } from "node:test"

import { keepUnread } from "../src/unread.ts"

type Listener = (event: object) => void
type Form = { id: string; metadata?: object }
const HERE = "ses_here"

/** A session with this in its prompt. A question takes the prompt's place, and gets all keys then. */
function terminal(prompt = "") {
  const screen = { prompt, answers: [] as string[], covered: false, forms: [] as Form[], session: (): string | undefined => HERE }
  const form = { list: (session: string) => (session === HERE ? screen.forms : []) }
  const listeners: Record<string, Listener[]> = { keypress: [], paste: [] }
  let onScreen = HERE
  const mode = () => (screen.covered ? "modal" : form.list(onScreen).length ? "form" : "base")
  let typed = 0
  const emit = (kind: string, event: { sequence?: string; bytes?: Uint8Array; ctrl?: boolean }) => {
    let isStopped = false
    const all = { ...event, preventDefault() {}, stopPropagation: () => void (isStopped = true) }
    for (const listener of listeners[kind]!) {
      listener(all)
      if (isStopped) return
    }
    const text = `${event.ctrl ? "ctrl+" : ""}${event.sequence ?? new TextDecoder().decode(event.bytes)}`
    if (mode() === "form") screen.answers.push(text)
    else screen.prompt = text === "\x7f" ? screen.prompt.slice(0, -1) : screen.prompt + text
  }
  const keyInput = {
    prependListener: (kind: string, listener: Listener) => void listeners[kind]!.unshift(listener),
    off: (kind: string, listener: Listener) => void (listeners[kind] = listeners[kind]!.filter((one) => one !== listener)),
    processParsedKey: (event: object) => emit("keypress", event),
    processPaste: (bytes: Uint8Array) => emit("paste", { bytes }),
  }
  const renderer = {
    keyInput,
    get currentFocusedEditor() {
      return mode() === "form" ? null : { plainText: screen.prompt }
    },
  }
  const left = new AbortController()
  const context = { data: { session: { form } }, keymap: { mode: { current: mode }, shortcuts: () => ["ctrl+q"] }, renderer }
  const all = keepUnread(context as never, () => screen.session(), () => typed, left.signal)
  keyInput.prependListener("keypress", () => (typed = Date.now()))
  const press = (sequence: string, more: { name?: string; ctrl?: boolean } = {}) => {
    emit("keypress", { name: sequence, sequence, ...more })
    mock.timers.tick(20)
  }
  mock.timers.tick(5_000)
  return {
    screen,
    press,
    type: (text: string) => [...text].forEach((letter) => press(letter)),
    enter: () => press("\r", { name: "return" }),
    paste: (text: string) => {
      emit("paste", { bytes: new TextEncoder().encode(text) })
      mock.timers.tick(20)
    },
    asks: (id: string, swarm?: object) => {
      screen.forms = [...screen.forms, { id, metadata: { swarm } }]
      // OpenCode looks at once.
      form.list(HERE)
    },
    goesTo: (session: string, ours: () => string | undefined) => {
      onScreen = session
      screen.session = ours
    },
    shows: () => form.list(HERE).map(({ id }) => id),
    all: () => all(HERE)!.map(({ id }) => id),
    left,
  }
}

beforeEach(() => {
  mock.timers.reset()
  mock.timers.enable({ apis: ["Date", "setInterval", "setTimeout"], now: 1_000_000 })
})

test("a question waits while someone types, and comes once they pause", () => {
  const { all, asks, enter, screen, shows, type } = terminal()
  type("My ne")
  asks("one")
  assert.deepEqual([shows(), all()], [[], ["one"]])
  type("xt")
  assert.equal(screen.prompt, "My next")
  mock.timers.tick(800)
  assert.deepEqual(shows(), [])
  mock.timers.tick(400)
  assert.deepEqual(shows(), ["one"])
  // Not before anyone can have read it.
  enter()
  assert.deepEqual([screen.prompt, screen.answers], ["My next", []])
  mock.timers.tick(1_200)
  enter()
  assert.deepEqual([screen.prompt, screen.answers], ["My next", ["\r"]])
})

test("whoever goes on typing has the prompt again, with all of it and in order", () => {
  for (const [before, more, after] of [
    ["My next", " 1 word", "My next 1 word"],
    ["", "hello", "hello"],
    ["", "just look", "just look"],
    ["", "2 hours", "2 hours"],
    ["teh", "\x7f\x7fhe", "the"],
  ] as const) {
    const { asks, screen, shows, type } = terminal(before)
    asks("one")
    assert.deepEqual(shows(), ["one"])
    type(more)
    assert.deepEqual([screen.prompt, screen.answers, shows()], [after, [], []], after)
    mock.timers.tick(1_200)
    assert.deepEqual(shows(), ["one"])
  }
  const { asks, paste, screen, shows } = terminal("See ")
  asks("one")
  asks("two")
  paste("this")
  assert.deepEqual([screen.prompt, screen.answers, shows()], ["See this", [], []])
})

test("an answer that comes too early does nothing, also if it would refuse", () => {
  for (const [key, more] of [["1", {}], ["\x1b", { name: "escape" }], ["c", { ctrl: true }], ["d", { ctrl: true }], ["q", { ctrl: true }]] as const) {
    const { asks, press, screen, shows } = terminal()
    asks("one")
    press(key, more)
    assert.deepEqual([screen.prompt, screen.answers, shows()], ["", [], ["one"]], key)
  }
  // Those for a prompt that has something in it get there.
  const { asks, press, screen } = terminal("My next")
  asks("one")
  press("c", { ctrl: true })
  assert.deepEqual([screen.prompt, screen.answers], ["My nextctrl+c", []])
  // What does something else in OpenCode still does.
  const other = terminal()
  other.asks("one")
  other.press("p", { ctrl: true })
  assert.deepEqual(other.screen.answers, ["ctrl+p"])
})

test("no question stays away for ever", () => {
  // As long as someone types, but the line at the bottom knows of it.
  const { all, asks, shows, type } = terminal()
  type("a")
  asks("one")
  for (let i = 0; i < 100; i++) {
    type("a")
    mock.timers.tick(900)
    assert.deepEqual([shows(), all()], [[], ["one"]])
  }
  mock.timers.tick(200)
  assert.deepEqual(shows(), ["one"])
  // Someone goes to another session or home, or our part can't say any more which one it is, and they still type.
  const failed = () => {
    throw new Error("broken")
  }
  for (const ours of [() => "ses_other", () => undefined, failed]) {
    const other = terminal()
    other.type("a")
    other.asks("one")
    assert.deepEqual(other.shows(), [])
    other.goesTo("ses_other", ours)
    for (let i = 0; i < 8; i++) other.type("a")
    assert.deepEqual(other.shows(), ["one"])
  }
})

test("nobody has read a question that something covers", () => {
  const { asks, enter, screen } = terminal()
  screen.covered = true
  asks("one")
  mock.timers.tick(3_000)
  screen.covered = false
  enter()
  assert.deepEqual(screen.answers, [])
  mock.timers.tick(1_200)
  enter()
  assert.deepEqual(screen.answers, ["\r"])
})

test("the whole text opens at once for those who chose it here, and waits for others who type", () => {
  const whole = { asks: { question: "q" }, whole: { question: "q" } }
  const here = terminal()
  here.asks("one", { asks: { question: "q" } })
  mock.timers.tick(1_200)
  here.enter()
  here.screen.forms = []
  here.asks("all of it", whole)
  assert.deepEqual(here.shows(), ["all of it"])
  const elsewhere = terminal()
  elsewhere.type("My ne")
  elsewhere.asks("all of it", whole)
  assert.deepEqual(elsewhere.shows(), [])
  mock.timers.tick(1_200)
  assert.deepEqual(elsewhere.shows(), ["all of it"])
})

test("nothing of it is left once the plugin ends", () => {
  const { asks, left, screen, shows, type } = terminal()
  type("My ne")
  asks("one")
  left.abort()
  assert.deepEqual(shows(), ["one"])
  type("x")
  assert.deepEqual(screen.answers, ["x"])
})
