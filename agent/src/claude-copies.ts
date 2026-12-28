// Copies and deletes what Claude Code keeps of conversations. Runs in a thread of its own, see
// `Folder` in `claude-files.ts`. It takes the place of OpenCode's, which isn't in this daemon.

import { ClaudeIO } from "@opencode/core/plugin/provider/claude-agent/claude/io"
import { parentPort, workerData } from "node:worker_threads"

type Asked = { name: keyof typeof ClaudeIO.helpers; args: [string, string] }

const { name, args } = workerData as Asked
try {
  parentPort?.postMessage({ value: await ClaudeIO.helpers[name](...args) })
} catch (error) {
  parentPort?.postMessage({ problem: String(error) })
}
