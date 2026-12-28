// Whether `try.mjs` notices what doesn't work and names the right part. Without the internet, so our
// own OpenCode stands in for another version. `online/versions.test.mjs` has real ones.

import assert from "node:assert/strict"
import { mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { copySource, tryParts } from "../try.mjs"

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

test("an OpenCode without a hook that we use doesn't fit", async () => {
  assert.deepEqual(await tryWith("src/guidance.ts", 'hook("context"', 'hook("gone"', ["fits", "basics"]), ["fits"])
})

test("an OpenCode that never calls one of our hooks fails with sandboxes", async () => {
  // Neither the types nor the check on a host can notice that.
  assert.deepEqual(await tryWith("src/guidance.ts", 'hook("context"', 'hook("gone" as string as "context"', ["fits", "basics", "sandbox"]), ["sandbox"])
})
