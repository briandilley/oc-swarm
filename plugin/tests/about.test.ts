import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { cpSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"
import { fileURLToPath } from "node:url"

import { versionsWith } from "../src/about.ts"

const folder = mkdtempSync(join(tmpdir(), "riley's copy "))
after(() => rmSync(folder, { recursive: true, force: true }))
const git = (...args: string[]) => {
  const env = { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_SYSTEM: "/dev/null" }
  const as = ["-c", "user.name=Alex", "-c", "user.email=alex@example.test"]
  return execFileSync("git", ["-C", folder, ...as, ...args], { env, encoding: "utf8" }).trim()
}
const commit = (text: string) => {
  writeFileSync(join(folder, "file"), text)
  git("add", "-A")
  git("commit", "-qm", text)
}
cpSync(fileURLToPath(new URL("../../version", import.meta.url)), join(folder, "version"))

test("the plugin knows its version, and how to get the server's", async () => {
  assert.deepEqual(await versionsWith("0.1.0", folder), { server: "0.1.0", here: undefined })
  git("init", "-q")
  commit("first")
  git("tag", "-a", "v0.1.0-beta.1", "-m", "beta")
  assert.deepEqual(await versionsWith(undefined, folder), { server: undefined, here: "0.1.0-beta.1" })
  assert.deepEqual(await versionsWith("0.1.0-beta.1", folder), { server: "0.1.0-beta.1", here: "0.1.0-beta.1" })
  const update = (version: string) => `'${folder.replace("'", `'\\''`)}/update' ${version}`
  assert.equal((await versionsWith("0.1.0", folder)).update, update("0.1.0"))
  // The same commit with another name.
  git("tag", "-a", "v0.1.0", "-m", "stable")
  assert.deepEqual(await versionsWith("0.1.0-beta.1", folder), { server: "0.1.0-beta.1", here: "0.1.0" })

  commit("second")
  const here = `0.1.0+1.${git("rev-parse", "--short=8", "HEAD")}`
  assert.deepEqual(await versionsWith(here, folder), { server: here, here })
  // Nobody can fetch what someone changed, and a server doesn't get to choose what people run.
  for (const server of ["0.1.0+changed", "0.1.0; rm -rf ~", "$(id)", "--older", "development"])
    assert.deepEqual(await versionsWith(server, folder), { server, here })
})
