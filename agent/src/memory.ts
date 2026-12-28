// The container of this daemon has a memory limit. When it is reached, Linux ends one process.

import type { ChildProcess } from "node:child_process"
import { readFileSync, writeFileSync } from "node:fs"

const EVENTS = "/sys/fs/cgroup/memory.events"
/** The first choice of Linux. */
const END_FIRST = "1000"

/** The worker saw that this ended the daemon before this one, with everything in it. */
export const endedLast = process.env.OUT_OF_MEMORY === "1"

/** Has Linux end this one before the daemon, which all sessions need. */
export function endFirst({ pid }: ChildProcess) {
  if (!pid) return
  try {
    writeFileSync(`/proc/${pid}/oom_score_adj`, END_FIRST)
  } catch {
    // It has ended already.
  }
}

/** Whether Linux ended anything in this container because memory ran out. */
export function hasRunOut() {
  try {
    return /^oom_kill [1-9]/m.test(readFileSync(EVENTS, "utf8"))
  } catch {
    return false
  }
}
