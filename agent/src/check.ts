// Whether this program works, before any daemon gets it: `node <program> check <home>`. That is an
// empty folder, or a copy of a daemon's home folder. "It starts" isn't enough. A version that can't
// read an older database may start and even list its sessions, and only the next prompt fails.
//
// The AI service is in here, and nothing can connect to anything. A copy may have logins in it, and
// the check doesn't rely on being in a container without a network.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { AbsolutePath, Location, Model, OpenCode, Provider, type Session } from "@opencode/sdk/effect"
import { Effect, Exit, Stream } from "effect"
import { spawn } from "node:child_process"
import { randomUUID } from "node:crypto"
import { existsSync, mkdirSync, realpathSync } from "node:fs"
import net from "node:net"
import { homedir } from "node:os"
import { join } from "node:path"

import { isOurs, sessionID } from "./ids"
import { settings } from "./settings"

/** The parts, in the words that the one who asked for the check may show. */
const PARTS = {
  start: "start",
  older: "go on with an older session",
  answer: "answer a prompt",
  ask: "ask before a command",
  stop: "stop an agent",
  goOn: "go on after a restart",
} as const
const WORKS = "works"
const FAILED = "failed"
/** For everything, in milliseconds. Changing a large database can take minutes. */
const LONGEST_CHECK = 10 * 60_000
/** For one turn, which asks nobody else. */
const LONGEST_TURN = "1 minute"

const ID = Provider.ID.make("swarm-check")
const MODEL = Model.Ref.make({ providerID: ID, id: Model.ID.make("check") })
/** An older session can be as long as the largest model allows. Summing it up is another matter. */
const NO_LIMIT = { context: 100_000_000, output: 16_000 }

/**
 * Ends with 0 and says "works", or names the part that failed. Why goes to the log only, because it
 * can be about someone's conversation.
 */
export async function check(home: string): Promise<number> {
  if (!home || real(home) === real(homedir())) {
    console.error("The check needs an empty folder, or a copy of a daemon's home folder. It changes what is in there.")
    return 2
  }
  mkdirSync(home, { recursive: true })
  const folder = real(home)
  // In a process of its own, because OpenCode and Node read these when they start. No key, proxy or
  // setting from here gets in, and no program of OpenCode that lies next to where this was started.
  const child = spawn(process.execPath, [realpathSync(process.argv[1] ?? ""), "check-in", folder], {
    cwd: folder,
    env: { PATH: process.env.PATH, HOME: folder, TMPDIR: folder },
    stdio: ["ignore", "pipe", "inherit"],
  })
  const late = setTimeout(() => child.kill("SIGKILL"), LONGEST_CHECK)
  let said = ""
  for await (const text of child.stdout) {
    said += text
    // Node can hang when it ends, see `ending.ts`.
    if (said.endsWith(`${WORKS}\n`) || said.endsWith(`${FAILED}\n`)) break
  }
  clearTimeout(late)
  child.kill("SIGKILL")
  const lines = said.trimEnd().split("\n")
  if (lines.at(-1) === WORKS) {
    console.log(WORKS)
    return 0
  }
  console.log(`${FAILED}: ${lines.findLast((line) => line !== FAILED) || PARTS.start}`)
  return 1
}

const real = (path: string) => (existsSync(path) ? realpathSync(path) : path)

/**
 * The check itself. Only `check` starts this, because it changes this process for good. Says each
 * part as it begins, so that `check` knows the last one, also if this crashes.
 */
export async function checkIn(home: string): Promise<never> {
  // Whatever a copy has in it, this can't use it. Names aren't looked up before that.
  net.Socket.prototype.connect = function () {
    return this.destroy(new Error("The check connects to nothing."))
  }
  const exit = await Effect.runPromiseExit(all(home))
  if (Exit.isFailure(exit)) console.error(`the check failed: ${exit.cause}`)
  console.log(Exit.isSuccess(exit) ? WORKS : FAILED)
  process.exit()
}

const all = (home: string) =>
  Effect.gen(function* () {
    const service = new Service()
    const data = join(home, ".swarm-daemon")
    const project = join(home, "check")
    mkdirSync(data, { recursive: true })
    mkdirSync(project, { recursive: true })
    const own = sessionID(randomUUID())
    yield* Effect.scoped(
      Effect.gen(function* () {
        begin("start")
        const opencode = yield* open(data, service)
        const older = yield* latest(opencode)
        if (older) {
          begin("older")
          yield* goOn(opencode, service, older)
        }
        begin("answer")
        const location = Location.Ref.make({ directory: AbsolutePath.make(project) })
        yield* opencode.sessions.create({ id: own, location, model: MODEL })
        yield* goOn(opencode, service, own)
        begin("ask")
        yield* asks(opencode, service, own)
        begin("stop")
        yield* stops(opencode, service, own)
      }),
    )
    yield* Effect.scoped(
      Effect.gen(function* () {
        begin("goOn")
        yield* goOn(yield* open(data, service), service, own)
      }),
    )
  })

const begin = (part: keyof typeof PARTS) => console.log(PARTS[part])

const open = (data: string, service: Service) =>
  OpenCode.create(settings(data, [service.plugin], (message) => console.error(message)))

/** The session that was used last, as the server knows them. */
const latest = (opencode: OpenCode.Interface) =>
  Effect.gen(function* () {
    let page = yield* opencode.sessions.list({ parentID: null, limit: 200, order: "desc" })
    while (true) {
      const found = page.data.find(({ id }) => isOurs(id))
      if (found || !page.cursor.next) return found?.id
      page = yield* opencode.sessions.list({ cursor: page.cursor.next, limit: 200 })
    }
  })

type Events = { type: string; data: Record<string, unknown>; n: number }[]

const logOf = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
  Stream.runCollect(opencode.experimental.session.log({ sessionID, follow: false })).pipe(
    Effect.map((all) =>
      [...all].flatMap((event): Events =>
        "durable" in event ? [{ type: event.type, data: event.data as never, n: event.durable.seq }] : [],
      ),
    ),
  )

/** What the agent said last that has to be in its next request. A summary takes the place of all before it. */
function lastSaid(events: Events) {
  let [said, sure] = ["", ""]
  for (const { type, data } of events) {
    if (type.startsWith("session.compaction.")) said = sure = ""
    if (type === "session.text.ended") said = String(data.text)
    if (type === "session.execution.succeeded") sure = said
  }
  return sure.trim().slice(0, 200)
}

/** Sends a prompt, does something in the meantime, and returns what happened until the agent was done. */
const turn = (opencode: OpenCode.Interface, id: Session.ID, text: string, meanwhile: Effect.Effect<unknown, unknown> = Effect.void) =>
  Effect.gen(function* () {
    const before = (yield* logOf(opencode, id)).at(-1)?.n ?? 0
    yield* opencode.sessions.prompt({ sessionID: id, text })
    yield* meanwhile
    while (true) {
      const events = (yield* logOf(opencode, id)).filter(({ n }) => n > before)
      // An older turn can end after this prompt was sent.
      const asked = events.findIndex((event) => JSON.stringify(event.data).includes(text))
      const ended = asked < 0 ? undefined : events.slice(asked).find(({ type }) => ENDS.includes(type))
      if (ended) return { events, ended }
      yield* Effect.sleep("50 millis")
    }
  }).pipe(Effect.timeout(LONGEST_TURN))

const ENDS = ["session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"]

const expect = (is: boolean, what: string) => (is ? Effect.void : Effect.fail(new Error(what)))

const goOn = (opencode: OpenCode.Interface, service: Service, id: Session.ID) =>
  Effect.gen(function* () {
    const said = lastSaid(yield* logOf(opencode, id))
    yield* opencode.sessions.switchModel({ sessionID: id, model: MODEL })
    const text = `Check ${randomUUID()}`
    const { events, ended } = yield* turn(opencode, id, text)
    yield* expect(ended.type === "session.execution.succeeded", `the turn ended with ${JSON.stringify(ended)}`)
    yield* expect(events.some(({ type, data }) => type === "session.text.ended" && data.text === ANSWER), "the answer is missing")
    const asked = service.asked.find((body) => body.includes(text))
    yield* expect(!!asked, "the AI service didn't get the prompt")
    yield* expect(!!asked?.includes(JSON.stringify(said).slice(1, -1)), "the AI service didn't get what was said before")
  })

const asks = (opencode: OpenCode.Interface, service: Service, id: Session.ID) =>
  Effect.gen(function* () {
    const text = `Check ${randomUUID()}`
    service.next = { text, command: "echo sw''arm" }
    const answer = Effect.gen(function* () {
      while (true) {
        const [request] = yield* opencode.permission.list({ sessionID: id })
        if (request) return yield* opencode.permission.reply({ sessionID: id, requestID: request.id, decision: "once" })
        yield* Effect.sleep("50 millis")
      }
    }).pipe(Effect.timeout(LONGEST_TURN))
    const { ended } = yield* turn(opencode, id, text, answer)
    yield* expect(ended.type === "session.execution.succeeded", `the turn ended with ${JSON.stringify(ended)}`)
    // Only the command itself writes it like this.
    yield* expect(service.asked.some((body) => body.includes(text) && body.includes("swarm\\n")), "the agent didn't get what the command said")
  })

const stops = (opencode: OpenCode.Interface, service: Service, id: Session.ID) =>
  Effect.gen(function* () {
    const text = `Check ${randomUUID()}`
    service.next = { text }
    const stop = Effect.gen(function* () {
      while (service.next) yield* Effect.sleep("50 millis")
      yield* opencode.sessions.interrupt({ sessionID: id })
    }).pipe(Effect.timeout(LONGEST_TURN))
    const { ended } = yield* turn(opencode, id, text, stop)
    yield* expect(ended.type === "session.execution.interrupted", `the turn ended with ${JSON.stringify(ended)}`)
  })

const ANSWER = "It works."

/** Answers every request of OpenCode before it leaves, whichever model and login it is for. */
class Service {
  /** What arrived for agents, but not for titles. */
  readonly asked: string[] = []
  /**
   * What to do once instead of answering this prompt: ask for a command, or say nothing at all.
   * Others can ask meanwhile, because OpenCode goes on with what was interrupted in a copy.
   */
  next: { text: string; command?: string } | undefined

  readonly plugin: Plugin = {
    id: "swarm-check",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.provider.transform((editor) => {
          for (const { provider } of [...editor.list()]) editor.remove(provider.id)
          const info: Provider.Info = {
            id: ID,
            name: "Check",
            activation: "enabled",
            package: "@opencode/ai/providers/openai-compatible",
            // No such address exists.
            settings: { baseURL: "http://check.invalid/v1", apiKey: "none", transport: "http" },
          }
          editor.add({ info, models: [{ ...Model.Info.default(ID, MODEL.id), name: "Check", limit: NO_LIMIT }] })
        })
        yield* context.session.hook("http.request", (event) =>
          Effect.promise(async () => {
            const body = await event.request.text()
            event.response = this.answer(body)
          }),
        )
      }),
  }

  private answer(body: string) {
    // Those without tools are for titles.
    if (JSON.parse(body).tools) this.asked.push(body)
    const next = this.next && this.asked.at(-1) === body && body.includes(this.next.text) ? this.next : undefined
    if (next) this.next = undefined
    const headers = { "content-type": "text/event-stream" }
    if (next && !next.command) return new Response(new ReadableStream(), { headers })
    const part = (delta: object, reason: string | null = null) =>
      `data: ${JSON.stringify({ id: "check", created: 1, model: "check", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason: reason }] })}\n\n`
    const input = JSON.stringify({ command: next?.command, description: "Check" })
    const call = { index: 0, id: "check", type: "function", function: { name: "shell", arguments: input } }
    const parts = next ? [part({ tool_calls: [call] }), part({}, "tool_calls")] : [part({ content: ANSWER }), part({}, "stop")]
    return new Response(`${parts.join("")}data: [DONE]\n\n`, { headers })
  }
}
