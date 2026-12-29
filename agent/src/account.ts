// On a Mac, the names of accounts come from a service of the system, which could also look them up elsewhere.
// So the profile that keeps a daemon to its proxy doesn't let it ask. OpenCode asks for its own name, but
// only to look for settings of that account, and there are none.

import { syncBuiltinESMExports } from "node:module"
import os from "node:os"

try {
  os.userInfo()
} catch {
  const uid = process.getuid?.() ?? -1
  const self = { uid, gid: process.getgid?.() ?? -1, username: `swarm-${uid}`, homedir: os.homedir(), shell: null }
  os.userInfo = (() => self) as typeof os.userInfo
  syncBuiltinESMExports()
}
