import assert from "node:assert/strict"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"

import { misses } from "../src/missed.ts"

const folder = mkdtempSync(join(tmpdir(), "oc-swarm-missed-"))
after(() => rmSync(folder, { recursive: true, force: true }))

test("the plugin sees that its new version is only in OpenCode's settings", async () => {
  const path = join(folder, "opencode.jsonc")
  /** What OpenCode knows is in `known`, and `text` is in the file by now. */
  const isMissed = (known: string[], text: string) => {
    writeFileSync(path, text)
    const data = known.map((target) => ({ id: "swarm", source: { type: "package", target }, state: { status: "active" } }))
    const client = {
      plugin: { list: async () => ({ data: [{ id: "other", source: { type: "local", path: folder } }, ...data] }) },
      config: { get: async () => [{ type: "directory", path: folder }, { type: "document", info: {} }, { type: "document", path, info: {} }] },
    }
    return misses(client as never, folder, "oc-swarm@0.2.0")
  }
  const old = ["oc-swarm@latest"]
  assert.equal(await isMissed(old, '{ "plugins": ["oc-swarm@0.2.0"] }'), true)
  assert.equal(await isMissed(old, '{ "theme": "https://a.test", "plugins": [{ "package": "oc-swarm@0.2.0" }] }'), true)
  assert.equal(await isMissed(["oc-swarm@0.2.0"], '{ "plugins": ["oc-swarm@0.2.0"] }'), false)
  assert.equal(await isMissed(old, '{ "plugins": ["oc-swarm@latest"] }'), false)
  assert.equal(await isMissed(old, '{ // "oc-swarm@0.2.0"\n /* "oc-swarm@0.2.0" */ "plugins": ["oc-swarm@0.2.0-beta.1"] }'), false)
  // After `add … && remove …`, OpenCode noticed only the first.
  const both = (state: object, text: string) => {
    writeFileSync(path, text)
    const data = [
      { id: "swarm", source: { type: "package", target: "oc-swarm@latest" }, state: { status: "active" } },
      { id: "swarm", source: { type: "package", target: "oc-swarm@0.2.0" }, state },
    ]
    return misses({ plugin: { list: async () => ({ data }) }, config: { get: async () => [{ type: "document", path }] } } as never, folder, "oc-swarm@0.2.0")
  }
  const duplicate = { status: "failed", error: "Duplicate plugin ID: swarm" }
  assert.equal(await both(duplicate, '{ "plugins": ["oc-swarm@0.2.0"] }'), true)
  assert.equal(await both(duplicate, '{ "plugins": ["oc-swarm@latest", "oc-swarm@0.2.0"] }'), false)
  assert.equal(await both({ status: "active" }, '{ "plugins": ["oc-swarm@0.2.0"] }'), false)
  // A folder that OpenCode loads right now.
  const loads = { plugin: { list: async () => ({ data: [] }) }, config: { get: async () => [{ type: "document", path }] } }
  writeFileSync(path, '{ "plugins": ["oc-swarm@0.2.0"] }')
  assert.equal(await misses(loads as never, folder, "oc-swarm@0.2.0"), false)
  // `opencode plugin add` made the file, and OpenCode only knows its folder.
  const other = { plugin: { list: async () => ({ data: [{ source: { type: "builtin" } }] }) }, config: { get: async () => [{ type: "directory", path: folder }] } }
  assert.equal(await misses(other as never, folder, "oc-swarm@0.2.0"), true)
  rmSync(path)
  assert.equal(await misses(other as never, folder, "oc-swarm@0.2.0"), false)
})
