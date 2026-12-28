// Which commands an agent believes to run, from what OpenCode told it about its subagents.

import { Cause, Effect, Exit, Fiber } from "effect"
import { build } from "esbuild"
import assert from "node:assert/strict"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))

/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/commands")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/usage-test.mjs")
  await build({
    entryPoints: [here("../src/commands.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { atMost, stillRunning } = await load()

const wait = (milliseconds: number) => new Promise((done) => setTimeout(done, milliseconds))

const SAID = "\n\nBackground work still running:\n"

test("a report says which commands still run", () => {
  const report = `<background-result kind="subagent">
Helped${SAID}- shell (sh_1): sleep 1
- subagent (General, sessionID: ses_2): Helps
- shell (sh_3, in ses_2): echo "a (b): c"
</background-result>`
  assert.deepEqual([...stillRunning(report, 5)], [
    ["sh_1", { whole: "sleep 1", at: 5 }],
    ["sh_3", { whole: 'echo "a (b): c"', at: 5 }],
  ])
})

test("only what OpenCode added at the end counts", () => {
  assert.equal(stillRunning("Helped", 5).size, 0)
  const both = `I saw this:${SAID}- shell (sh_1): sleep 1\nThat was all.${SAID}- shell (sh_2): sleep 2`
  assert.deepEqual([...stillRunning(both, 5).keys()], ["sh_2"])
})

test("nobody waits long for a message that hangs, and none that fails gets in the way", async () => {
  const said: string[] = []
  const log = (message: string) => void said.push(message)
  const start = Date.now()
  // Like in OpenCode, nobody can interrupt it.
  await Effect.runPromise(atMost(100, Effect.uninterruptible(Effect.promise(() => wait(2000))), log))
  assert.ok(Date.now() - start < 1000)
  await Effect.runPromise(atMost(100, Effect.die("broken"), log))
  await Effect.runPromise(atMost(100, Effect.void, log))
  assert.equal(said.length, 2)
  assert.match(said[0] ?? "", /too long/)
  assert.match(said[1] ?? "", /broken/)
})

test("a prompt that is interrupted meanwhile doesn't go on", async () => {
  let wentOn = false
  const prompt = Effect.gen(function* () {
    yield* atMost(300, Effect.never, () => {})
    wentOn = true
  })
  const fiber = Effect.runFork(prompt)
  await wait(50)
  await Effect.runPromise(Fiber.interrupt(fiber))
  const exit = await Effect.runPromise(Fiber.await(fiber))
  await wait(400)
  assert.ok(Exit.isFailure(exit) && Cause.hasInterrupts(exit.cause))
  assert.equal(wentOn, false)
})
