import assert from "node:assert/strict"
import { syncBuiltinESMExports } from "node:module"
import os, { userInfo } from "node:os"
import { test } from "node:test"

test("a daemon that can't ask the system for its own name goes on", async () => {
  // As Node does it, under the profile of a Mac.
  os.userInfo = () => {
    throw new Error("A system error occurred: uv_os_get_passwd returned ENOENT (no such file or directory)")
  }
  syncBuiltinESMExports()
  await import("../src/account.ts")
  // Packages import it like this.
  const { uid, username, homedir } = userInfo()
  assert.deepEqual([uid, username, homedir], [process.getuid?.(), `swarm-${process.getuid?.()}`, os.homedir()])
})
