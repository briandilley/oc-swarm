// Where Claude Code is, and Anthropic's package for it. The worker puts both here, unchanged and
// checked. All plans use the same ones.

import { constants, existsSync } from "node:fs"
import { access } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

const PROGRAMS = join(homedir(), ".swarm-claude")
/** This one comes last. */
export const PROGRAM = join(PROGRAMS, "claude")
export const SDK = join(PROGRAMS, "sdk.mjs")

export const isInstalled = () =>
  access(PROGRAM, constants.X_OK).then(
    () => existsSync(SDK),
    () => false,
  )
