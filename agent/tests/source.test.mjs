// Whether the label can tell if two programs have the same source. The server asks that before it
// says that a host has another program than its own.

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { appendFileSync, cpSync, mkdtempSync, realpathSync, renameSync, rmSync, symlinkSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { fileURLToPath } from "node:url"

import { labelOf } from "../label.mjs"

const repository = fileURLToPath(new URL("../../", import.meta.url))
const top = realpathSync(mkdtempSync(join(tmpdir(), "source-")))
const PARTS = [
  ...["src", "build.mjs", "label.mjs", "threads.mjs", "tsconfig.json", "package.json", "package-lock.json", "older/package.json"].map((name) => `agent/${name}`),
  "plugin/src",
  "crates/protocol/src/lib.rs",
  "crates/protocol/proto",
  "crates/worker/src/claude.rs",
]

const build = (...words) => spawnSync(process.execPath, ["build.mjs", ...words], { cwd: join(top, "agent"), encoding: "utf8" })
function built(...words) {
  const { status, stderr } = build(...words)
  assert.equal(status, 0, stderr)
  return labelOf(join(top, "target/sandbox/agent-daemon.mjs"))
}

before(() => {
  for (const part of PARTS) cpSync(join(repository, part), join(top, part), { recursive: true })
  symlinkSync(join(repository, "agent/node_modules"), join(top, "agent/node_modules"))
})
after(() => rmSync(top, { recursive: true, force: true }))

test("the source is the same wherever it is built, and differs after each change", () => {
  const first = built()
  assert.deepEqual(first, labelOf(join(repository, "target/sandbox/agent-daemon.mjs")))
  // Nothing of these gets into the program.
  for (const file of ["plugin/src/tui.tsx", "crates/protocol/proto/swarm/v1/worker.proto"]) appendFileSync(join(top, file), "\n// More\n")
  assert.equal(built().source, first.source)

  const seen = new Set([first.source])
  // The daemon, one of its threads, what it shares with others, and what decides about packages.
  const files = ["agent/src/ids.ts", "agent/src/claude-copies.ts", "plugin/src/frame.ts", "crates/protocol/proto/swarm/v1/sandbox.proto"]
  for (const file of [...files, "agent/package-lock.json"]) {
    appendFileSync(join(top, file), file.endsWith(".json") ? "\n" : "\n// More\n")
    const { source, ...label } = built()
    assert.ok(!seen.has(source), file)
    seen.add(source)
    assert.deepEqual({ ...label, source: first.source }, first)
  }
})

test("nobody can build a program that forgets the way back", () => {
  const [file, away] = ["agent/older/package.json", "away.json"].map((name) => join(top, name))
  renameSync(file, away)
  const { status, stderr } = build()
  assert.notEqual(status, 0)
  assert.match(stderr, /agent\/older\/package\.json is missing/)
  assert.deepEqual(built("--without-older").goesBackTo, [])
  renameSync(away, file)
})
