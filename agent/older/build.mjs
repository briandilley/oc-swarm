// Builds the older program, for `back.test.mjs` and `../../check-update`: the same source and the same
// build, but with the packages in this folder.

import { execFileSync } from "node:child_process"
import { cpSync, realpathSync, symlinkSync } from "node:fs"
import { join } from "node:path"
import { fileURLToPath } from "node:url"

const repository = fileURLToPath(new URL("../../", import.meta.url))

/** Needs an empty folder, and returns where the program is in it. */
export function buildOlder(folder) {
  const top = realpathSync(folder)
  for (const part of ["agent/src", "agent/build.mjs", "agent/label.mjs", "agent/threads.mjs", "agent/tsconfig.json", "plugin/src"])
    cpSync(join(repository, part), join(top, part), { recursive: true })
  cpSync(join(repository, "agent/older/package-lock.json"), join(top, "agent/package-lock.json"))
  symlinkSync(join(repository, "crates"), join(top, "crates"))
  symlinkSync(join(repository, "agent/older/node_modules"), join(top, "agent/node_modules"))
  for (const [program, ...words] of [["node_modules/.bin/tsc"], [process.execPath, "build.mjs", "--without-older"]])
    execFileSync(program, words, { cwd: join(top, "agent"), stdio: "inherit" })
  return join(top, "target/sandbox/agent-daemon.mjs")
}

if (import.meta.main) buildOlder(process.argv[2])
