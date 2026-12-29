// Whether `try.mjs` notices what doesn't work and names the right part. Without the internet, so our
// own OpenCode stands in for another version. `online/versions.test.mjs` has real ones.

import assert from "node:assert/strict"
import { mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { copySource, fullHeaps, testsOf, tryParts } from "../try.mjs"

const repository = fileURLToPath(new URL("../../", import.meta.url))
const TESTED = join(repository, "target/sandbox/agent-daemon.mjs")
const top = realpathSync(mkdtempSync(join(tmpdir(), "try-test-")))
const agent = join(top, "agent")

before(() => {
  copySource(top)
  symlinkSync(join(repository, "agent/node_modules"), join(agent, "node_modules"))
  // All of them would take minutes.
  for (const file of readdirSync(join(agent, "tests"))) if (/\.test\./.test(file) && file !== "hooks.test.mjs") rmSync(join(agent, "tests", file))
})
after(() => rmSync(top, { recursive: true, force: true }))

/** Tries these parts with one place in our source changed. */
async function tryWith(file, before, after, parts) {
  const path = join(agent, file)
  const text = readFileSync(path, "utf8")
  assert.equal(text.split(before).length, 2, `${before} isn't in ${file} once`)
  writeFileSync(path, text.replace(before, after))
  try {
    return await tryParts(top, TESTED, parts)
  } finally {
    writeFileSync(path, text)
  }
}

test("the builder only runs tests that work there", () => {
  // It runs in Alpine, without a network. A test that needs anything else, such as a Mac or a program that Alpine doesn't
  // have, makes it refuse every version of OpenCode. So put a new one here only if it works there, which `./check-images`
  // tries, and otherwise into `NOT_ABOUT_OPENCODE`.
  const { sandbox, claude, chatgpt } = testsOf(join(repository, "agent"))
  assert.deepEqual(sandbox.sort(), [
    "account.test.ts",
    "apart.test.mjs",
    "borders.test.ts",
    "check.test.mjs",
    "cleaning.test.ts",
    "commands.test.ts",
    "ending.test.ts",
    "entries.test.ts",
    "hooks.test.mjs",
    "oldest.test.mjs",
    "present.test.ts",
    "sandbox.test.ts",
    "shared-models.test.mjs",
    "shared.test.ts",
    "titles.test.mjs",
    "usage.test.ts",
  ])
  assert.deepEqual([claude, chatgpt], [["claude-plans.test.mjs"], ["chatgpt.test.mjs", "requests.test.mjs"]])
})

test("an OpenCode without a hook that we use doesn't fit", async () => {
  assert.deepEqual(await tryWith("src/guidance.ts", 'hook("context"', 'hook("gone"', ["fits", "basics"]), ["fits"])
})

test("an OpenCode that never calls one of our hooks fails with sandboxes", async () => {
  // Neither the types nor the check on a host can notice that.
  assert.deepEqual(await tryWith("src/guidance.ts", 'hook("context"', 'hook("gone" as string as "context"', ["fits", "basics", "sandbox"]), ["sandbox"])
})

test("a failure for lack of memory can be told apart from others", async () => {
  const before = fullHeaps
  // This is the last test here, so nothing else needs it.
  rmSync(join(agent, "tests/hooks.test.mjs"))
  const file = join(agent, "tests/memory.test.mjs")
  const fails = async (text) => {
    writeFileSync(file, text)
    assert.deepEqual(await tryParts(top, TESTED, ["sandbox"]), ["sandbox"])
  }
  try {
    await fails("throw new Error()")
    assert.equal(fullHeaps, before)
    const all = "const all = []; for (;;) all.push(new Array(1e5).fill(0))"
    await fails(`import { spawnSync } from "node:child_process"
      process.exit(spawnSync(process.execPath, ["--max-old-space-size=30", "-e", ${JSON.stringify(all)}], { stdio: "inherit" }).status ?? 1)`)
    assert.ok(fullHeaps > before)
  } finally {
    rmSync(file)
  }
})
