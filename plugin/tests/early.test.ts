import assert from "node:assert/strict"
import { EventEmitter } from "node:events"
import { beforeEach, mock, test } from "node:test"

import { onceSeen } from "../src/early.ts"

beforeEach(() => {
  mock.timers.reset()
  mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
})

/** A prompt with this in it, and the list that opens over it. */
function terminal(typed: string) {
  const prompt = { plainText: typed }
  const search = { plainText: "" }
  const renderer = { currentFocusedEditor: prompt as { plainText: string } | null, keyInput: new EventEmitter() }
  let choose = (_: string) => {}
  const chosen = onceSeen({ renderer } as never, () => new Promise<string>((done) => (choose = done)))
  /** Whether the list gets this key. */
  const press = (name: string) => {
    let isKept = false
    renderer.keyInput.emit("keypress", { name, preventDefault: () => (isKept = true), stopPropagation: () => {} })
    return !isKept
  }
  return { renderer, search, press, chosen, choose: (what: string) => choose(what) }
}

test("a list only gets an Enter once someone could have read it", () => {
  const { renderer, search, press } = terminal("Fern")
  // OpenCode moves the keys a moment after it shows the list.
  assert.equal(press("return"), false)
  renderer.currentFocusedEditor = null
  assert.equal(press("return"), false)
  renderer.currentFocusedEditor = search
  assert.equal(press("return"), false)
  assert.equal(press("kpenter"), false)
  for (const key of ["f", "down", "escape"]) assert.equal(press(key), true, key)
  mock.timers.tick(499)
  assert.equal(press("return"), false)
  mock.timers.tick(1)
  assert.equal(press("return"), true)
})

test("whoever searches in it already can choose at once", () => {
  const { renderer, search, press } = terminal("")
  renderer.currentFocusedEditor = search
  search.plainText = "Fern"
  assert.equal(press("return"), true)
})

test("it keeps nothing once the list is closed", async () => {
  const { renderer, press, chosen, choose } = terminal("")
  choose("one")
  assert.equal(await chosen, "one")
  assert.equal(press("return"), true)
  assert.equal(renderer.keyInput.listenerCount("keypress"), 0)
})
