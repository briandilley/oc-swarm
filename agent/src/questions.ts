// What agents ask before they act. OpenCode forgets this when it stops, so the server
// hears about all of it again each time it connects.

import type { OpenCode } from "@opencode/sdk/effect"
import { type Permission, type Session, SessionMessage } from "@opencode/sdk/effect"
import { Effect, Stream } from "effect"

import { LEAVE_FOLDER } from "./borders"
import { type Answer, LONGEST_TEXT, type Question, type Settled, toolID } from "./entries"
import { idOf, sessionID as sessionIDOf } from "./ids"

type Open = {
  /** The server's session that this belongs to. The asker is either that or a subagent. */
  session: string
  request: Permission.Request
  question: Question
  answered?: { answer: Answer; reason?: string }
}

export type Reply = { id: string; answer: Answer; reason: string }

/** How many settled questions to remember, in case the server missed what became of them. */
const MOST_SETTLED = 1000
const TOO_LONG = "This is too long for a person to check. Put it in a file, and run that instead."

/** What people read instead of what OpenCode calls it. */
const NAMES: Record<string, string> = { [LEAVE_FOLDER]: "outside its folder" }

const record = (input: unknown) => (typeof input === "object" && input !== null ? input : { input })

/** The session that a person sees. Subagents have their own below it. */
export const rootOf = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
  Effect.gen(function* () {
    let session = yield* opencode.sessions.get({ sessionID })
    while (session.parentID) session = yield* opencode.sessions.get({ sessionID: session.parentID })
    return session.id
  })

export class Questions {
  private readonly open = new Map<string, Open>()
  private readonly settled: { session: string; event: Settled }[] = []

  constructor(
    private readonly opencode: OpenCode.Interface,
    private readonly tell: (session: string, event: Question | Settled) => void,
    private readonly say: (message: string) => void,
  ) {}

  /** What a session waits for right now. */
  of = (session: string) =>
    [...this.open.values()].filter((open) => open.session === session).map(({ question }) => question)

  settledOf = (session: string) => this.settled.filter((one) => one.session === session).map(({ event }) => event)

  watch = () =>
    Stream.runForEach(
      this.opencode.events.subscribe({
        types: [
          "permission.asked",
          "permission.replied",
          "session.tool.success",
          "session.tool.failed",
          "session.execution.succeeded",
          "session.execution.failed",
          "session.execution.interrupted",
        ],
      }),
      (event) => {
        switch (event.type) {
          case "permission.asked":
            return this.asked(event.data)
          case "permission.replied":
            return Effect.sync(() => this.settle(event.data.requestID))
          // Work that is interrupted stops waiting without saying so.
          case "session.tool.success":
          case "session.tool.failed":
            return this.over(({ question }) => question.tool === toolID(event.data))
          case "session.execution.succeeded":
          case "session.execution.failed":
          case "session.execution.interrupted":
            return this.over(({ request }) => request.sessionID === event.data.sessionID)
        }
        return Effect.void
      },
    )

  private over = (matches: (open: Open) => boolean) =>
    Effect.sync(() => {
      for (const open of [...this.open.values()]) if (matches(open)) this.settle(open.request.id)
    })

  private settle(id: string) {
    const open = this.open.get(id)
    if (!open) return
    this.open.delete(id)
    const event: Settled = { type: "settled", id, answer: "none", ...open.answered }
    this.settled.push({ session: open.session, event })
    if (this.settled.length > MOST_SETTLED) this.settled.shift()
    this.tell(open.session, event)
  }

  private asked = (request: Permission.Request) =>
    Effect.gen({ self: this }, function* () {
      const { permission } = this.opencode
      const root = yield* rootOf(this.opencode, request.sessionID)
      const call = request.source && (yield* this.call(request.sessionID, request.source))
      const question: Question = {
        type: "asks",
        id: request.id,
        tool: request.source
          ? toolID({ assistantMessageID: request.source.messageID, id: request.source.id })
          : request.id,
        name: call?.name ?? request.action,
        // What the request itself has is only an extract, so prefer the call.
        input: {
          ...(call && record(call.input)),
          // The path in the call may be a link, and doesn't say where that leads.
          ...(call && request.action !== LEAVE_FOLDER ? {} : { [NAMES[request.action] ?? request.action]: request.resources.join("\n") }),
        },
        similar: [...new Set(request.save)],
        subagent: root !== request.sessionID,
      }
      // It would have to be cut to show it, and then nobody knows what they allow.
      if (JSON.stringify(question).length > LONGEST_TEXT) {
        const { sessionID, id } = request
        return yield* permission.reply({ sessionID, requestID: id, decision: "reject", message: TOO_LONG })
      }
      const session = idOf(root)
      this.open.set(request.id, { session, request, question })
      this.tell(session, question)
    }).pipe(
      // It is gone by now, or something is wrong. Nobody may wait for this forever.
      Effect.catchCause((cause) => {
        this.say(`can't pass on a question: ${cause}`)
        return this.opencode.sessions.interrupt({ sessionID: request.sessionID }).pipe(Effect.ignore)
      }),
    )

  private call = (sessionID: Session.ID, { messageID, id }: NonNullable<Permission.Request["source"]>) =>
    Effect.gen({ self: this }, function* () {
      const message = yield* this.opencode.sessions.message.get({ sessionID, messageID: SessionMessage.ID.make(messageID) })
      if (message.type !== "assistant") return undefined
      for (const part of message.content)
        if (part.type === "tool" && part.id === id) return { name: part.name, input: part.state.input as unknown }
      return undefined
    })

  /** Does nothing if it was answered before, or if the agent doesn't wait for it any more. */
  answer = (session: string, { id, answer, reason }: Reply) =>
    Effect.gen({ self: this }, function* () {
      const open = this.open.get(id)
      if (!open || open.session !== session || open.answered) return
      const { sessionID, action, source } = open.request
      const same = [open]
      const others = [...this.open.values()].filter((other) => other !== open && !other.answered)
      if (answer === "session") {
        const similar = new Set(open.question.similar)
        yield* this.allow([sessionIDOf(session), sessionID], action, [...similar])
        const covers = ({ question }: Open) => question.similar.length > 0 && question.similar.every((one) => similar.has(one))
        same.push(...others.filter((other) => other.session === session && other.request.action === action && covers(other)))
      }
      // OpenCode then also refuses what else the same step asked for.
      const refused = (other: Open) => answer === "refuse" && other.request.source?.messageID === source?.messageID
      const answered = { answer, ...(reason ? { reason } : {}) }
      for (const one of [...same, ...others.filter(refused)]) one.answered = answered
      for (const { request } of same)
        yield* this.opencode.permission
          .reply({
            sessionID: request.sessionID,
            requestID: request.id,
            // Its "always" would also count for the person's other sessions.
            decision: answer === "refuse" ? "reject" : "once",
            ...(reason ? { message: reason } : {}),
          })
          .pipe(Effect.catchTag("PermissionNotFoundError", () => Effect.void))
    })

  /** Subagents that start later get the rules of their parent. */
  private allow = (sessions: Session.ID[], action: string, resources: string[]) =>
    Effect.forEach(new Set(sessions), (sessionID) =>
      Effect.gen({ self: this }, function* () {
        const { permissions = [] } = yield* this.opencode.sessions.get({ sessionID })
        const more = resources.map((resource) => ({ action, resource, effect: "allow" as const }))
        yield* this.opencode.sessions.update({ sessionID, permissions: [...permissions, ...more] })
      }),
    )
}
