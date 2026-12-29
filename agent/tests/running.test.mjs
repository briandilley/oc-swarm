// Whether `run-tests.mjs` repeats a file only if nothing but its end went wrong, and says what did.

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"
import { fileURLToPath } from "node:url"

const RUN = fileURLToPath(new URL("../run-tests.mjs", import.meta.url))
const top = realpathSync(mkdtempSync(join(tmpdir(), "running-")))
after(() => rmSync(top, { recursive: true, force: true }))

const CRASH = 'process.kill(process.pid, "SIGSEGV")'
/** Once all tests have passed, as Node does it. */
const LATER = (what) => `after(() => { setInterval(() => {}, 1000); setTimeout(() => { ${what} }, 100) })`

/** Runs a file whose second test and end do this. Returns what it says about files, and whether it works. */
function tried(name, { second = "", more = "" }) {
  writeFileSync(
    join(top, name),
    `import { existsSync, writeFileSync } from "node:fs"
    import { after, test } from "node:test"
    test("one", () => {})
    test("two", async () => { await new Promise((resolve) => setTimeout(resolve, 50)); ${second} })
    test("three", (t) => t.test("inside", () => {}))
    ${more}`,
  )
  // Node runs nothing if it thinks that it's in a test already.
  const { NODE_TEST_CONTEXT: _, ...env } = process.env
  const { status, stdout } = spawnSync(process.execPath, [RUN, name], { cwd: top, env, encoding: "utf8", timeout: 30_000 })
  return [status, ...stdout.split("\n").filter((line) => line.startsWith(`${name}: `) || line.startsWith("Once more"))]
}

const passed = (name, end) => `${name}: tests passed: 4, failed: 0, never finished: 0, its process ended with ${end}`

test("a file whose tests all pass works", () => {
  assert.deepEqual(tried("fine.test.mjs", {}), [0])
})

test("a file that only ended badly runs once more", () => {
  const once = LATER(`if (existsSync("once")) process.exit(); writeFileSync("once", ""); ${CRASH}`)
  assert.deepEqual(tried("once.test.mjs", { more: once }), [0, passed("once.test.mjs", "SIGSEGV"), "Once more: once.test.mjs"])
})

test("a file that always ends badly has failed", () => {
  const twice = (name, end) => [1, passed(name, end), `Once more: ${name}`, passed(name, end)]
  assert.deepEqual(tried("crash.test.mjs", { more: LATER(CRASH) }), twice("crash.test.mjs", "SIGSEGV"))
  assert.deepEqual(tried("code.test.mjs", { more: LATER("process.exit(3)") }), twice("code.test.mjs", "code 3"))
})

test("a file with a failed test has failed, however it ends", () => {
  const more = LATER(`if (existsSync("failed")) process.exit(); writeFileSync("failed", ""); ${CRASH}`)
  // Then Node doesn't say how it ended.
  assert.deepEqual(tried("failed.test.mjs", { second: 'throw new Error("no")', more }), [
    1, "failed.test.mjs: tests passed: 3, failed: 1, never finished: 0",
  ])
})

test("a file that ends before all of its tests has failed", () => {
  assert.deepEqual(tried("middle.test.mjs", { second: CRASH }), [
    1, "middle.test.mjs: tests passed: 1, failed: 0, never finished: 2, its process ended with SIGSEGV",
  ])
  // `node --test` says that this one passed.
  assert.deepEqual(tried("exit.test.mjs", { second: "process.exit(0)" }), [1, "exit.test.mjs: tests passed: 1, failed: 0, never finished: 2"])
})

test("a file that fails outside of its tests has failed", () => {
  assert.deepEqual(tried("after.test.mjs", { more: 'after(() => { throw new Error("no") })' }), [
    1, "after.test.mjs: tests passed: 4, failed: 0, never finished: 0, it failed outside of them",
  ])
  const [status, ...says] = tried("load.test.mjs", { more: 'throw new Error("no")' })
  assert.equal(status, 1)
  assert.match(says.join("\n"), /^load\.test\.mjs: tests passed: 0, .* its process ended with code \d+$/)
})
