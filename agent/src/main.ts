// The agent daemon. The worker runs one for each person, in a container without a
// network. It answers only the server, whose requests the worker passes on.

import { OpenCode } from "@opencode/sdk/effect"
import { Effect, Exit, Scope } from "effect"
import http from "node:http"
import { homedir } from "node:os"
import { join } from "node:path"

import { borders, LEAVE_FOLDER } from "./borders"
import { ChatGPT, type ChatGPTPlan } from "./chatgpt"
import { onlyChosen, subagents } from "./chosen"
import type { Plan } from "./claude"
import { addThread, deleteUnfinished, Folder } from "./claude-files"
import { ClaudePlans } from "./claude-plans"
import { type Connection, Connections } from "./connections"
import { endBySignal } from "./ending"
import { addResizer, Files } from "./files"
import { Guidances } from "./guidance"
import { Refused } from "./helper"
import type { Place } from "./ids"
import { Interrupted } from "./interrupted"
import { present } from "./present"
import type { Reply } from "./questions"
import { Refusals } from "./refusals"
import { providers } from "./sandbox"
import { type Count, type Line, type Positions, type Prompt, type Remove, Sessions, type Stop } from "./sessions"
import { type Returned, Shared, SHARED } from "./shared"
import { type Given, SharedModels } from "./shared-models"
import { Titles } from "./titles"
import { Usage } from "./usage"

/** Everything else is refused, including tools that newer versions add. */
const TOOLS = ["edit", "glob", "grep", "read", "skill", "subagent", "write"]
/** Its owner decides each time. Even in a sandbox, commands can send files elsewhere. */
const ASK_FIRST = "shell"
const ALIVE_EVERY = 5_000
/** What the server hears about a prompt. */
const TAKEN = { taken: 204, gone: 410, later: 425, files: 428 }
const LONGEST_BODY = 16 * 1024 * 1024

// Signing in to a Claude plan is `claude auth login` from Claude Code itself, which a
// person has to see and answer. This runs it where the agents here find the login.
if (process.argv[2] === "claude") process.exit(await new Folder().signIn(process.argv.slice(3)))
if (process.argv[2] === "claude-plan") process.exit(await new Folder(process.argv[3] ?? "").signIn(process.argv.slice(4)))

deleteUnfinished()
addResizer()
addThread()
const connections = new Connections()
const data = join(homedir(), ".swarm-daemon")
const guidances = new Guidances(join(data, "guidance"))
const interrupted = new Interrupted()
const refusals = new Refusals()
/** Keeps keys and logins out of whatever leaves this daemon or its memory. */
const redact = (text: string): string => chatgpt.redact(connections.redact(text))
const say = (message: string) => console.error(redact(message))
const claude = new ClaudePlans(say, refusals.byClaude)
const chatgpt = new ChatGPT(say)
const usage = new Usage()
const shared = new Shared()
const sharedModels = new SharedModels()
const titles = new Titles()

const opencode = OpenCode.create({
  database: { path: join(data, "opencode.db") },
  events: { persist: true },
  models: { fetch: false },
  plugins: [
    // Has to stay first, see there.
    onlyChosen(sharedModels),
    // These two before the next one, which removes what OpenCode knows, and refuses what it doesn't.
    chatgpt.plugin,
    sharedModels.plugin,
    connections.plugin,
    claude.plugin,
    guidances.plugin,
    interrupted.plugin,
    present,
    usage.plugin,
    refusals.plugin,
    shared.plugin,
    titles.plugin,
    borders,
    subagents(sharedModels),
  ],
  workspaceProviders: providers,
  // Nothing from a project may change how the daemon works. What it may tell agents
  // comes from the plugin above.
  config: {
    directory: join(data, "config"),
    claude: false,
    project: false,
    content: JSON.stringify({
      update: "disable",
      permissions: [
        { action: "*", resource: "*", effect: "deny" },
        ...TOOLS.map((action) => ({ action, resource: "*", effect: "allow" })),
        // The server asks about these before it passes them on.
        { action: SHARED, resource: "*", effect: "allow" },
        // The plugin for folders decides when that is needed.
        ...[ASK_FIRST, LEAVE_FOLDER].map((action) => ({ action, resource: "*", effect: "ask" })),
      ],
    }),
  },
  instructions: { claude: false },
  log: {
    level: "warn",
    emit: ({ level, message, attributes, cause }) =>
      say(`${level} ${message} ${JSON.stringify(attributes ?? {})} ${cause ?? ""}`),
  },
})

/** What agents here may use. */
type Connected = {
  services: Connection[]
  plan: boolean
  claude?: string[]
  chatgpt?: string[]
  shared?: Given | null
}

let isEnding = false

async function serve(sessions: Sessions, request: http.IncomingMessage, response: http.ServerResponse) {
  const [, kind, id, more] = (request.url ?? "").split("/")
  const body = await read(request)
  if (kind === "end") {
    // From the worker, which stops this daemon as soon as it has the answer.
    isEnding = true
    await chatgpt.end()
    return void response.writeHead(204).end()
  }
  // As if it had stopped already. The server asks the next daemon again.
  if (isEnding) return void response.destroy()
  if (kind === "connections") {
    // Older servers only know one Claude plan, which has no ID here.
    const { services, plan, claude: claudes, chatgpt: plans, shared } = body as Connected
    await Effect.runPromise(connections.set(services))
    await Effect.runPromise(sharedModels.set(shared))
    await claude.allow(plan, claudes ?? [])
    await chatgpt.allow(plans ?? [])
    response.writeHead(204).end()
  } else if (kind === "logins") {
    send(response, 200, { ...(await claude.saved()), chatgpt: await chatgpt.saved() })
  } else if (kind === "plan" && id === "sign-out") {
    response.writeHead((await claude.signOut()) ? TAKEN.taken : TAKEN.later).end()
  } else if (kind === "claude" && id && more === "sign-out") {
    response.writeHead((await claude.signOut(id)) ? TAKEN.taken : TAKEN.later).end()
  } else if (kind === "tools") {
    await Effect.runPromise(shared.set((body as { tools: Parameters<typeof shared.set>[0] }).tools))
    response.writeHead(204).end()
  } else if (kind === "calls" && id) {
    shared.give(id, body as Returned)
    response.writeHead(204).end()
  } else if (kind === "chatgpt" && id && more === "begin") {
    const { port } = body as { port?: number | null }
    send(response, 200, await chatgpt.begin(id, port))
  } else if (kind === "chatgpt" && id && more === "finish") {
    const { address } = body as { address: string }
    send(response, 200, await chatgpt.finish(id, address))
  } else if (kind === "chatgpt" && id && more === "sign-out") {
    const confirmed = await chatgpt.signOut(id)
    if (confirmed === undefined) response.writeHead(TAKEN.later).end()
    else send(response, 200, { confirmed })
  } else if (kind === "chatgpt" && id && more === "settle") {
    await chatgpt.settle(id)
    response.writeHead(204).end()
  } else if (kind === "sessions" && !id) {
    send(response, 200, { sessions: await Effect.runPromise(sessions.all()) })
    // The second is for prompts with files. Older daemons don't know it, and would start without them.
  } else if (kind === "sessions" && id && (more === "prompts" || more === "prompts-with-files")) {
    const exit = await Effect.runPromiseExit(sessions.prompt(id, body as Prompt))
    if (Exit.isFailure(exit)) say(`can't take a prompt: ${exit.cause}`)
    response.writeHead(Exit.isFailure(exit) ? 500 : TAKEN[exit.value]).end()
  } else if (kind === "sessions" && id && more === "answers") {
    await Effect.runPromise(sessions.answer(id, body as Reply))
    response.writeHead(204).end()
  } else if (kind === "sessions" && id && more === "stop") {
    send(response, 200, await Effect.runPromise(sessions.stop(id, body as Stop)))
  } else if (kind === "sessions" && id && more === "remove") {
    await Effect.runPromise(sessions.remove(id, body as Remove))
    response.writeHead(204).end()
  } else if (kind === "sessions" && id && more === "usage") {
    send(response, 200, await Effect.runPromise(sessions.usage(id, body as Count)))
  } else if (kind === "sessions" && id && more === "changes") {
    const changes = await sessions.changes(id, body as Place).catch((error) => {
      if (error instanceof Refused) return error
      throw error
    })
    if (changes instanceof Refused) send(response, 409, { problem: changes.message })
    else send(response, 200, changes)
  } else if (kind === "follow") {
    await follow(sessions, body as Positions, response)
  } else {
    response.writeHead(404).end()
  }
}

/**
 * Everything that the server hears goes through here. Models can write half a character, and
 * cutting a text can leave one. JSON has a form for that, which the server can't read. So this
 * is `toWellFormed()` for the JSON, where it also reaches the names of fields.
 */
const toText = (body: object) =>
  redact(JSON.stringify(body).replace(/\\(?:u(d[89a-f]..)|.)/g, (escaped, half) => (half ? "\ufffd" : escaped)))

const send = (response: http.ServerResponse, status: number, body: object) =>
  response.writeHead(status, { "content-type": "application/json" }).end(toText(body))

/** Answers with one line of JSON for each entry, until the server leaves. */
async function follow(sessions: Sessions, after: Positions, response: http.ServerResponse) {
  response.writeHead(200, { "content-type": "application/x-ndjson" }).flushHeaders()
  const write = (line: Line | Plan | ChatGPTPlan | { type: "alive" }) => response.write(`${toText(line)}\n`)
  const send = (line: Line) =>
    Effect.suspend(() => {
      if (write(line) || response.destroyed) return Effect.void
      return Effect.callback<void>((resume) => {
        const done = () => {
          response.off("drain", done).off("close", done)
          resume(Effect.void)
        }
        response.on("drain", done).on("close", done)
      })
    })
  const alive = setInterval(() => write({ type: "alive" }), ALIVE_EVERY)
  const leave = [claude.follow(write), chatgpt.follow(write)]
  const left = Effect.callback<void>((resume) => void response.on("close", () => resume(Effect.void)))
  const exit = await Effect.runPromiseExit(Effect.race(Effect.scoped(sessions.follow(after, send)), left))
  clearInterval(alive)
  for (const end of leave) end()
  if (Exit.isFailure(exit)) say(`can't follow sessions: ${exit.cause}`)
  response.end()
}

async function read(request: http.IncomingMessage): Promise<unknown> {
  const parts: Buffer[] = []
  let size = 0
  for await (const part of request as AsyncIterable<Buffer>) {
    size += part.length
    if (size > LONGEST_BODY) throw new Error("too long")
    parts.push(part)
  }
  return JSON.parse(Buffer.concat(parts).toString() || "null")
}

// Lives as long as the process.
const started = await Effect.runPromise(Scope.provide(opencode, Scope.makeUnsafe()))
// OpenCode loads plugins once a folder needs them. What this deletes may be older than that.
Effect.runPromiseExit(started.plugin.list({ location: { directory: data } })).then((exit) => {
  if (Exit.isFailure(exit)) say(`can't load plugins: ${exit.cause}`)
})
const files = new Files(say)
const starts = join(data, "starts")
const sessions = new Sessions(
  started, starts, guidances, interrupted, connections, sharedModels, claude, chatgpt, usage, files, shared, titles, redact, say,
)
Effect.runPromiseExit(sessions.watch()).then((exit) => {
  // Agents would wait for answers forever. The worker starts this again.
  say(`stopped hearing questions: ${Exit.isFailure(exit) ? exit.cause : "it ended"}`)
  endBySignal()
})
const server = http.createServer((request, response) => {
  serve(sessions, request, response).catch((error) => {
    say(`failed request: ${error}`)
    response.destroy()
  })
})
// Following takes as long as it takes.
server.requestTimeout = 0
server.listen(Number(process.env.PORT), "127.0.0.1", () => say("ready"))
