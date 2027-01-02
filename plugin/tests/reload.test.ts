// What the plugin makes of OpenCode closing a folder, in orders that the real OpenCode only has now and then.

import assert from "node:assert/strict"
import { test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { filledIn, untilNext } from "../src/native.ts"

/** One plugin that OpenCode loaded, with its forms. OpenCode closes those and each new one, and only then says so. */
function load(location: { directory: string; workspaceID?: string }) {
  const states: { status: string }[] = []
  let isClosed = false
  let say = (_: object) => {}
  const context = {
    location,
    event: {
      subscribe: async function* ({ signal }: { signal: AbortSignal }) {
        while (!signal.aborted) yield await new Promise<object>((done) => (say = done))
      },
    },
    session: {
      form: {
        create: async () => ({ id: `${states.push({ status: isClosed ? "cancelled" : "pending" }) - 1}` }),
        get: async ({ formID }: { formID: string }) => ({ state: { ...states[Number(formID)]! } }),
        cancel: async ({ formID }: { formID: string }) => void (states[Number(formID)]!.status = "cancelled"),
      },
    },
  }
  const left = new AbortController()
  const { over, takeOver } = untilNext(context as never, left.signal)
  const escape = () => states.forEach((one) => (one.status = "cancelled"))
  return {
    over,
    takeOver,
    escape,
    /** Resolves to nothing if this is over, and to an empty answer if someone closed the question. */
    asks: () => filledIn(context as never, "ses_one", "May it?", [], over),
    hears: async (from: object = location) => {
      say({ type: "location.shutdown", location: from })
      await sleep(20)
    },
    closes: () => {
      isClosed = true
      escape()
    },
    ends: () => left.abort(),
  }
}
const isSettled = (answer: Promise<unknown>) => Promise.race([answer.then(() => true), sleep(800, false)])

test("a question waits for the next plugin if OpenCode closes the folder, and nobody refuses it", async () => {
  const old = load({ directory: "/one" })
  const before = old.asks()
  await sleep(50)
  old.closes()
  await old.hears()
  assert.equal(await isSettled(before), false)
  // Also one that comes later in the same answer.
  const later = old.asks()
  assert.equal(await isSettled(later), false)
  const next = load({ directory: "/one" })
  next.takeOver()
  assert.deepEqual(await Promise.all([before, later]), [undefined, undefined])
  assert.ok(old.over.aborted && !next.over.aborted)
  next.ends()
})

test("a folder that OpenCode gave up while it loaded closes no question of the one after it", async () => {
  const old = load({ directory: "/two" })
  old.closes()
  await old.hears()
  const givenUp = load({ directory: "/two" })
  const now = load({ directory: "/two" })
  // It says so to everybody in the folder, before the new one is ready.
  await now.hears()
  now.takeOver()
  assert.ok(old.over.aborted && !now.over.aborted)
  givenUp.takeOver()
  assert.ok(!now.over.aborted)
  const first = now.asks()
  await sleep(50)
  now.escape()
  assert.deepEqual(await first, {})

  // The same while a question is open.
  const second = now.asks()
  await sleep(50)
  await now.hears()
  await sleep(400)
  now.escape()
  assert.deepEqual(await second, {})

  // It still hears when its own turn has come.
  const third = now.asks()
  await sleep(50)
  now.closes()
  await now.hears()
  assert.equal(await isSettled(third), false)
  const next = load({ directory: "/two" })
  next.takeOver()
  assert.equal(await third, undefined)
  for (const one of [givenUp, next]) one.ends()
})

test("the same folder in another workspace has nothing to do with it", async () => {
  const here = load({ directory: "/three" })
  await here.hears({ directory: "/three", workspaceID: "other" })
  const other = load({ directory: "/three", workspaceID: "other" })
  other.takeOver()
  assert.ok(!here.over.aborted)
  const question = here.asks()
  await sleep(50)
  here.escape()
  assert.deepEqual(await question, {})
  for (const one of [here, other]) one.ends()
})
