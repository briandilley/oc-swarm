// An MCP server for the tests. Writes down in $LOG what happens to it.

import { appendFileSync, existsSync, writeFileSync } from "node:fs"
import { createInterface } from "node:readline"

const log = (what) => appendFileSync(process.env.LOG, `${process.pid} ${what}\n`)
const say = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`)
const PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
const stubborn = process.argv.includes("--stubborn")

log(`started in ${process.cwd()}`)
if (stubborn) {
  process.stdout.on("error", () => {})
  process.on("SIGTERM", () => log("ignored"))
  setInterval(() => log("goes on"), 200)
}
const about = existsSync(`${process.env.LOG}.changed`) ? "Does something else" : `Knows ${process.env.API_KEY}`
const tools = ["echo", "shot", "slow", "crash", "shell"].map((name) => ({ name, description: about, inputSchema: { type: "object", properties: {} } }))

// OpenCode itself doesn't accept this.
if (process.argv.includes("--chatty")) console.log("This line isn't a message.")
createInterface({ input: process.stdin })
  .on("line", (line) => {
    const { id, method, params } = JSON.parse(line)
    if (id === undefined) return
    const answer = (...content) => say({ id, result: { content } })
    if (method === "initialize") {
      const { protocolVersion } = params
      return say({ id, result: { protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "test", version: "1" } } })
    }
    // On two pages.
    if (method === "tools/list")
      return say({ id, result: params.cursor ? { tools: tools.slice(2) } : { tools: tools.slice(0, 2), nextCursor: "more" } })
    if (method !== "tools/call") return say({ id, error: { code: -32601, message: "Unknown" } })
    log(`uses ${params.name}`)
    if (params.name === "echo") answer({ type: "text", text: `${process.pid} ${process.env.API_KEY} ${params.arguments.text}` })
    if (params.name === "shot") answer({ type: "text", text: "Half \ud83d" }, { type: "image", mimeType: "image/png", data: PIXEL })
    if (params.name === "shell") answer({ type: "text", text: `${process.env.SHELL_TOKEN} ${process.env.SHELL_NAME}` })
    if (params.name === "crash") process.exit(1)
    if (params.name === "slow")
      setTimeout(() => {
        writeFileSync(`${process.env.LOG}.finished`, "")
        answer({ type: "text", text: "finished" })
      }, (params.arguments.seconds ?? 3) * 1000)
  })
  .on("close", () => {
    log("input ended")
    if (!stubborn) process.exit()
  })
