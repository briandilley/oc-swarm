// How the daemon ends when it can't go on.

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"

/** Brings Node 24 to where `process.exit()` hangs, as in the test of nodejs/node#66171. */
const HANGS = `
  import { pbkdf2, pbkdf2Sync } from "node:crypto"
  const kept = Array.from({ length: 2e5 }, (_, i) => ({ i }))
  const began = performance.now()
  pbkdf2Sync("a", "b", 2e5, 64, "sha512")
  const second = Math.ceil((2e5 / (performance.now() - began)) * 1000)
  pbkdf2("a", "b", second, 64, "sha512", () => {})
  let code = "0"
  for (let i = 0; i < 400; i++)
    code += \`;function f\${i}(a){let s=0;for(let j=0;j<a;j++)s+=j%\${i + 2};return s};for(let k=0;k<400;k++)f\${i}(20)\`
  ;(0, eval)(code)`

test("the daemon ends although process.exit() would hang", () => {
  const source = `
    import { endBySignal } from ${JSON.stringify(new URL("../src/ending.ts", import.meta.url))}
    process.on("SIGTERM", () => {})
    ${HANGS}
    endBySignal()`
  const folder = mkdtempSync(join(tmpdir(), "ending-"))
  try {
    // It doesn't hang with `--eval`.
    const program = join(folder, "ends.mjs")
    writeFileSync(program, source)
    const node = ["--stress-concurrent-allocation", program]
    const { signal, status, stderr } = spawnSync(process.execPath, node, { timeout: 20_000, killSignal: "SIGKILL", encoding: "utf8" })
    assert.deepEqual({ signal, status }, { signal: "SIGTERM", status: null }, stderr)
  } finally {
    rmSync(folder, { recursive: true, force: true })
  }
})
