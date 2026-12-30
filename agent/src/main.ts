// The agent daemon. The worker runs one for each person, usually in a container without a
// network. It answers only the server, whose requests the worker passes on.

import "./account"

import { OpenCode } from "@opencode/sdk/effect"
import { Effect, Exit, Scope } from "effect"
import http from "node:http"
import { homedir } from "node:os"
import { join } from "node:path"

import { borders } from "./borders"
import { ChatGPT } from "./chatgpt"
import type { Whose } from "./chatgpt-login"
import { check, checkIn } from "./check"
import { onlyChosen, subagents } from "./chosen"
import { addThread, deleteUnfinished, Folder } from "./claude-files"
import { ClaudePlans } from "./claude-plans"
import { Cleaning, type Said } from "./cleaning"
import { lostCommands } from "./commands"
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
import { type Count, type Positions, type Prompt, type Remove, Sessions, type Stop } from "./sessions"
import { settings } from "./settings"
import { type Returned, Shared } from "./shared"
import { type Given, SharedModels } from "./shared-models"
import { Titles } from "./titles"
import { Usage } from "./usage"
import { listen } from "./worker"

const ALIVE_EVERY = 5_000
/** What the server hears about a prompt. */
const TAKEN = { taken: 204, gone: 410, later: 425, files: 428 }
const LONGEST_BODY = 16 * 1024 * 1024

// Signing in to a Claude plan is `claude auth login` from Claude Code itself, which a
// person has to see and answer. This runs it where the agents here find the login.
if (process.argv[2] === "claude") process.exit(await new Folder().signIn(process.argv.slice(3)))
if (process.argv[2] === "claude-plan") process.exit(await new Folder(process.argv[3] ?? "").signIn(process.argv.slice(4)))

// Whether this program works on a host, before any daemon there gets it.
if (process.argv[2] === "check") process.exit(await check(process.argv[3] ?? ""))
if (process.argv[2] === "check-in") await checkIn(process.argv[3] ?? "")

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
const cleaning = new Cleaning(redact, connections.isModel)
const claude = new ClaudePlans(say, refusals.byClaude)
const chatgpt = new ChatGPT(say)
const usage = new Usage()
const shared = new Shared(cleaning.finds)
const sharedModels = new SharedModels()
const titles = new Titles()

const opencode = OpenCode.create(
  settings(
    data,
    [
      // Has to stay first, see there.
      onlyChosen(sharedModels),
      // Before that of Claude plans, which takes what agents are told as it is by then.
      guidances.plugin,
      // These two before the next one, which removes what OpenCode knows, and refuses what it doesn't.
      chatgpt.plugin,
      sharedModels.plugin,
      connections.plugin,
      claude.plugin,
      interrupted.plugin,
      lostCommands,
      present,
      usage.plugin,
      refusals.plugin,
      shared.plugin,
      titles.plugin,
      borders,
      subagents(sharedModels),
    ],
    say,
  ),
)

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
    await Promise.all([chatgpt.end(), claude.end()])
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
    // As it is. The daemon made all of this link, without any key or login. Its random parts can look
    // like one by chance, and nobody could sign in with a link that has something removed.
    sendText(response, 200, JSON.stringify(await chatgpt.begin(id, port)))
  } else if (kind === "chatgpt" && id && more === "finish") {
    const { address, whose } = body as { address: string; whose?: Whose | null }
    send(response, 200, await chatgpt.finish(id, address, whose ?? undefined))
  } else if (kind === "chatgpt" && id && more === "whose") {
    // Older daemons don't know this one and the next, so the server takes a 404 as "can't tell".
    // As it is, because this code can look like a key by chance too.
    sendText(response, 200, JSON.stringify({ whose: (await chatgpt.whose(id)) ?? null }))
  } else if (kind === "chatgpt" && id && more === "is-for") {
    const { whose } = body as { whose: Whose }
    sendText(response, 200, JSON.stringify({ same: (await chatgpt.isFor(id, whose)) ?? null }))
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

/** Everything that the server hears goes through here, except a link to sign in. */
const toText = (body: Said) => JSON.stringify(cleaning.clean(body))

const send = (response: http.ServerResponse, status: number, body: Said) => sendText(response, status, toText(body))

const sendText = (response: http.ServerResponse, status: number, json: string) =>
  response.writeHead(status, { "content-type": "application/json" }).end(json)

/** Answers with one line of JSON for each entry, until the server leaves. */
async function follow(sessions: Sessions, after: Positions, response: http.ServerResponse) {
  response.writeHead(200, { "content-type": "application/x-ndjson" }).flushHeaders()
  const write = (line: Said) => response.write(`${toText(line)}\n`)
  const send = (line: Said) =>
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
listen(server, () => say("ready"))
