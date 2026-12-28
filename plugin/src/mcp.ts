// A copy of one of the person's MCP servers, only for a remote agent. OpenCode doesn't let
// plugins use its own, and that one belongs to the local work anyway.

import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process"

/** How to start one. What is in the environment is often secret. */
export type Start = { command: string[]; environment: Record<string, string>; directory: string }
export type Tool = { name: string; description: string; input: Record<string, unknown> }
/** What a tool returned, as MCP has it. Nothing in it can be trusted. */
export type Result = { content?: unknown; isError?: unknown; structuredContent?: unknown }

const PROTOCOL = "2025-06-18"
/** Some download themselves first. */
const LONGEST_START = 90_000
/** How long it may take to end by itself, which also closes its browser. */
const LEAVING = 3_000
const LARGEST_MESSAGE = 32 * 1024 * 1024
const LONGEST_COMPLAINT = 2_000
const MOST_PAGES = 20
/** Far more than anyone can share. */
const MOST_TOOLS = 1_000

/**
 * Ends a copy that goes on after OpenCode is gone, whatever ended that. It waits for the end
 * of its input, which only this process holds open. Every shell understands this way to end a
 * group.
 */
const GUARD = 'read -r _; sleep 3; kill -s TERM -- "-$1"; sleep 3; kill -s KILL -- "-$1"'

/** The MCP server said no, or isn't there any more. */
export class Failure extends Error {}

/** Asks for one page of tools after another. */
export async function allTools(ask: (page: { cursor?: unknown }) => Promise<unknown>) {
  const all: Tool[] = []
  let cursor: unknown
  for (let page = 0; page < MOST_PAGES && all.length < MOST_TOOLS; page += 1) {
    const answer = await ask(cursor === undefined ? {} : { cursor })
    const { tools, nextCursor } = (answer ?? {}) as { tools?: unknown; nextCursor?: unknown }
    for (const tool of Array.isArray(tools) ? tools : []) {
      const { name, description, inputSchema } = tool ?? {}
      if (typeof name !== "string" || typeof inputSchema !== "object" || !inputSchema) continue
      all.push({ name, description: typeof description === "string" ? description : "", input: inputSchema })
    }
    cursor = nextCursor
    if (cursor === undefined || cursor === null) break
  }
  return all
}

type Waiting = { done: (result: unknown) => void; failed: (error: Error) => void }

export class Copy {
  /** Once nothing of it runs any more. */
  readonly ended: Promise<void>
  /** What it complained about last. Only for the person at this computer, because it may
   * have secrets. */
  complaint = ""
  private readonly program: ChildProcessWithoutNullStreams
  private readonly waiting = new Map<number, Waiting>()
  private asked = 0
  private isOver = false
  private rest: Buffer[] = []
  private size = 0

  private constructor({ command: [program, ...args], environment, directory }: Start) {
    const own = Object.entries(process.env).filter(([name]) => !name.startsWith("OPENCODE"))
    this.program = spawn(program!, args, {
      cwd: directory,
      env: { ...Object.fromEntries(own), ...environment },
      stdio: ["pipe", "pipe", "pipe"],
      // Its own group, so that everything it starts can end with it.
      detached: true,
    })
    const { pid } = this.program
    const guard = pid && spawn("/bin/sh", ["-c", GUARD, "sh", String(pid)], { stdio: ["pipe", "ignore", "ignore"], detached: true })
    if (guard) guard.on("error", () => this.end())
    this.ended = new Promise((ended) => {
      const over = () => {
        this.over()
        // Whatever it started and left behind. Then the number may belong to someone else.
        this.signal("SIGKILL")
        if (guard) guard.kill("SIGKILL")
        ended()
      }
      this.program.on("exit", over)
      this.program.on("error", (error) => {
        this.complaint ||= error.message
        if (!pid) over()
      })
    })
    this.program.stdin.on("error", () => {})
    this.program.stdout.on("data", (part: Buffer) => this.heard(part))
    this.program.stderr.on("data", (part: Buffer) => {
      this.complaint = (this.complaint + part.toString()).slice(-LONGEST_COMPLAINT)
    })
  }

  /** Starts one, and waits until it is ready. */
  static async start(how: Start, left: AbortSignal) {
    const copy = new Copy(how)
    const signal = AbortSignal.any([left, AbortSignal.timeout(LONGEST_START)])
    try {
      const clientInfo = { name: "oc-swarm", version: "1.0.0" }
      await copy.ask("initialize", { protocolVersion: PROTOCOL, capabilities: {}, clientInfo }, signal)
      copy.say({ method: "notifications/initialized" })
      return copy
    } catch (error) {
      copy.end()
      await copy.ended
      throw new Failure("This MCP server didn't start on the device. Nothing happened.", { cause: copy.complaint || error })
    }
  }

  get isRunning() {
    return !this.isOver
  }

  /** Everything that it can do. */
  tools(left: AbortSignal) {
    const signal = AbortSignal.any([left, AbortSignal.timeout(LONGEST_START)])
    return allTools((page) => this.ask("tools/list", page, signal))
  }

  async use(tool: string, input: unknown, left: AbortSignal) {
    return ((await this.ask("tools/call", { name: tool, arguments: input }, left)) ?? {}) as Result
  }

  /** Has it end now. */
  end() {
    if (this.over()) return
    this.program.stdin.end()
    const running = () => this.program.exitCode === null && this.program.signalCode === null
    const later = [
      setTimeout(() => running() && this.signal("SIGTERM"), LEAVING),
      setTimeout(() => running() && this.signal("SIGKILL"), LEAVING * 2),
    ]
    void this.ended.then(() => later.forEach(clearTimeout))
  }

  /** Nobody gets an answer any more. Says whether that was so already. */
  private over() {
    const before = this.isOver
    this.isOver = true
    for (const { failed } of this.waiting.values()) failed(new Failure("The MCP server ended on the device. Nobody knows whether this happened."))
    this.waiting.clear()
    return before
  }

  private signal(signal: "SIGTERM" | "SIGKILL") {
    try {
      if (this.program.pid) process.kill(-this.program.pid, signal)
    } catch {
      // Nothing of it is left.
    }
  }

  private say(message: object) {
    if (!this.isOver) this.program.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`)
  }

  private ask(method: string, params: object, left: AbortSignal) {
    return new Promise<unknown>((done, failed) => {
      if (left.aborted || this.isOver) return failed(new Failure("The MCP server ended on the device. Nothing happened."))
      const id = (this.asked += 1)
      const stop = () => {
        this.waiting.delete(id)
        this.say({ method: "notifications/cancelled", params: { requestId: id } })
        failed(new Failure("This was stopped."))
      }
      const over = (then: () => void) => {
        left.removeEventListener("abort", stop)
        then()
      }
      left.addEventListener("abort", stop)
      this.waiting.set(id, {
        done: (result) => over(() => done(result)),
        failed: (error) => over(() => failed(error)),
      })
      this.say({ id, method, params })
    })
  }

  /** Each line is a message. */
  private heard(part: Buffer) {
    let from = 0
    for (let end = part.indexOf(10); end >= 0; end = part.indexOf(10, from)) {
      this.rest.push(part.subarray(from, end))
      from = end + 1
      const line = Buffer.concat(this.rest).toString()
      this.rest = []
      this.size = 0
      this.understand(line)
    }
    this.rest.push(part.subarray(from))
    this.size += part.length - from
    if (this.size > LARGEST_MESSAGE) this.end()
  }

  private understand(line: string) {
    let message: { id?: unknown; method?: unknown; result?: unknown; error?: { message?: unknown } } | null
    try {
      message = JSON.parse(line)
    } catch {
      // Some print other things too.
      return
    }
    if (typeof message !== "object" || !message) return
    const { id, method, result, error } = message
    if (typeof method === "string") {
      if (id === undefined) return
      // Agents can't answer questions, and nobody here is asked for more.
      if (method === "ping") return this.say({ id, result: {} })
      return this.say({ id, error: { code: -32601, message: "Not available" } })
    }
    const waiting = typeof id === "number" ? this.waiting.get(id) : undefined
    if (!waiting) return
    this.waiting.delete(id as number)
    if (error) waiting.failed(new Failure(typeof error.message === "string" ? error.message : "It failed."))
    else waiting.done(result)
  }
}
