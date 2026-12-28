// Tools that people share from their own devices. An agent's call goes to the server, which
// asks the person and passes it on. Nothing in the sandbox can reach them, only the tools here.
// Those for writing to other agents of the same plan go the same way, and the server is their end.
//
// This never repeats a call. If the server doesn't know one any more, it says so, because
// nobody can tell whether the tool did something already.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { type OpenCode, type Session, Tool } from "@opencode/sdk/effect"
import { Effect } from "effect"
import { randomUUID } from "node:crypto"
import { isDeepStrictEqual } from "node:util"

import { toolID } from "./entries"
import { folderOf, idOf, type Place, sandboxOf } from "./ids"
import { rootOf } from "./questions"

/** OpenCode doesn't ask about these, because the server does. */
export const SHARED = "shared"

/** Also for tools that nobody shares any more. The server gives all of them such names. */
export const isShared = (tool: string) => tool.startsWith("shared_")

type SharedTool = {
  /** What agents call it. Always different from the daemon's own tools. */
  name: string
  description: string
  input: Record<string, unknown>
  device: string
  server: string
  tool: string
  /** The sessions that have it. Without this, all do. */
  places?: Place[]
}

type Part = { type: "text"; text: string } | { type: "image"; mime: string; data: string }
export type Returned = { failed: boolean; content: Part[] }

export type Call =
  | {
      type: "call"
      id: string
      device: string
      server: string
      tool: string
      /** The same in the session's entries. */
      call: string
      name: string
      input: unknown
      subagent: boolean
    }
  /** The agent doesn't wait for it any more. */
  | { type: "call-over"; id: string }

/** Tells the server. Returns whether it is there. */
type Tell = (session: string, call: Call) => boolean

/** For each session. The server ignores any more. */
const MOST_CALLS = 4
const TOO_MANY = "Too many shared tools at once, so nothing happened. Wait for the others first."
const HAS_KEY =
  "Nothing happened, because this has an AI key or another login in it, and those can't go to other tools or agents. " +
  "Leave it out and try again. If it is an ordinary word, someone saved it as the key of an AI service. The person you " +
  "work for can say on the swarm's web page, under AI connections, that this service needs no key."
const AWAY = "The swarm's server is away right now, so nothing happened. Try again later."

export class Shared {
  private tools: SharedTool[] = []
  /** For each folder where agents work, how to have OpenCode look at the tools again. */
  private readonly reloads = new Set<() => Effect.Effect<void>>()
  /** The calls that wait for the server. */
  private readonly waiting = new Map<string, { session: string; give: (returned: Returned) => void }>()
  private readonly work = Promise.withResolvers<{ opencode: OpenCode.Interface; tell: Tell }>()

  constructor(
    /** Whether something has a key or a login in it. */
    private readonly hasKey: (input: unknown) => boolean,
  ) {}

  start = (opencode: OpenCode.Interface, tell: Tell) => this.work.resolve({ opencode, tell })

  /**
   * Replaces all of them. The server says what they are each time it connects, and mostly they are
   * the same as before, or there are still none. Then OpenCode has nothing to load again.
   */
  set = (tools: SharedTool[]) =>
    Effect.suspend(() => {
      if (isDeepStrictEqual(tools, this.tools)) return Effect.void
      this.tools = tools
      return Effect.forEach([...this.reloads], (reload) => reload(), { discard: true })
    })

  /** Every call that waits for the server. */
  calls = () => [...this.waiting.keys()]

  /** Does nothing if the agent doesn't wait for it any more. */
  give = (id: string, returned: Returned) => this.waiting.get(id)?.give(returned)

  private use = ({ name, device, server, tool }: SharedTool, input: unknown, context: Tool.Context) =>
    Effect.gen({ self: this }, function* () {
      // Taking it out would have the tool do something else than the agent wanted, and nobody would know.
      if (this.hasKey(input)) return yield* new Tool.Error({ message: HAS_KEY })
      const { opencode, tell } = yield* Effect.promise(() => this.work.promise)
      const root = yield* rootOf(opencode, context.sessionID)
      const session = idOf(root)
      const id = randomUUID()
      const call = toolID({ assistantMessageID: context.messageID, id: context.id })
      const subagent = (root as Session.ID) !== context.sessionID
      const returned = yield* Effect.callback<Returned>((resume) => {
        const fail = (text: string) => resume(Effect.succeed({ failed: true, content: [{ type: "text", text }] }))
        if ([...this.waiting.values()].filter((one) => one.session === session).length >= MOST_CALLS) return fail(TOO_MANY)
        const isThere = tell(session, { type: "call", id, device, server, tool, call, name, input, subagent })
        if (!isThere) return fail(AWAY)
        const give = (returned: Returned) => {
          this.waiting.delete(id)
          resume(Effect.succeed(returned))
        }
        this.waiting.set(id, { session, give })
        return Effect.sync(() => {
          if (this.waiting.delete(id)) tell(session, { type: "call-over", id })
        })
      })
      if (returned.failed) return yield* new Tool.Error({ message: textOf(returned) })
      return { content: returned.content.map(toContent) }
    }).pipe(Effect.catchTag("Session.NotFoundError", () => new Tool.Error({ message: "This session is gone." })))

  readonly plugin: Plugin = {
    id: "swarm-shared",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        const { directory, workspaceID } = context.location
        const sandbox = sandboxOf(workspaceID)
        if (!sandbox) return
        // Every session has a folder of its own, and its subagents work there too.
        const isHere = (place: Place) => place.sandbox === sandbox && place.folder === folderOf(directory)
        yield* context.tool.transform((editor) => {
          for (const tool of this.tools) {
            if (tool.places && !tool.places.some(isHere)) continue
            editor.add({
              name: tool.name,
              description: tool.description,
              input: tool.input,
              options: { codemode: false, permission: SHARED },
              execute: (input, context) => this.use(tool, input, context),
            })
          }
        })
        const reload = () => context.tool.reload()
        this.reloads.add(reload)
        yield* Effect.addFinalizer(() => Effect.sync(() => this.reloads.delete(reload)))
      }),
  }
}

const textOf = ({ content }: Returned) =>
  content.map((part) => (part.type === "text" ? part.text : "[image]")).join("\n") || "The tool failed."

const toContent = (part: Part) =>
  part.type === "text"
    ? part
    : { type: "file" as const, uri: `data:${part.mime};base64,${part.data}`, mime: part.mime, name: "image" }
