// A service can refuse a picture that looks fine, and OpenCode would send it again in each later
// turn. So this takes such pictures out and asks again at once. It only remembers them until this
// daemon ends. After that, the service refuses them once more and they are taken out again.

import type { SessionRequestMessage } from "@opencode/plugin/effect/session"
import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { Session } from "@opencode/sdk/effect"
import { Effect } from "effect"

import { isShared } from "./shared"

const REFUSED = ["provider.invalid-request", "provider.content-filter"]
const REFUSED_IT = "A picture was here. The AI service refused a request with it, so it isn't shown."
const INSTEAD = `[${REFUSED_IT} Its file is still there. Tell the person if that matters.]`
/** For what a shared tool returned, which never was in the sandbox. */
const INSTEAD_OF_SHARED = `[${REFUSED_IT} It came from a shared tool, so the sandbox has no file of it. Tell the person if that matters.]`
export const WITHOUT =
  "The AI service refused a request with pictures, so the agent went on without them. It said: "

type Asked = {
  /** The pictures since the last reply, which are the likely ones, and those before. */
  fresh: string[]
  older: string[]
  replies: number
}

type Known = {
  hidden: Set<string>
  asked?: Asked
  /** Those that this took out since the last reply. */
  tried: string[]
  /** Set if Claude Code said so, whose failures OpenCode doesn't tell apart. */
  refused?: boolean
}

export class Refusals {
  private readonly sessions = new Map<Session.ID, Known>()

  private of(session: Session.ID) {
    const known: Known = this.sessions.get(session) ?? { hidden: new Set(), tried: [] }
    this.sessions.set(session, known)
    return known
  }

  /** Claude Code failed because of what it was asked. It keeps its own copy of the conversation,
   * and OpenCode gives it a new one once a picture is missing from this. */
  byClaude = (session: Session.ID) => void (this.of(session).refused = true)

  readonly plugin: Plugin = {
    id: "swarm-refusals",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.session.hook("context", (event) =>
          Effect.sync(() => {
            const known = this.of(event.sessionID)
            const { messages, asked } = without(event.messages, known.hidden)
            event.messages = messages
            // The service took what was left.
            if (asked.replies !== known.asked?.replies) known.tried = []
            known.asked = asked
          }),
        )
        for (const kind of ["compaction", "title"] as const)
          yield* context.session.hook(kind, (event) =>
            Effect.sync(() => {
              const hidden = this.sessions.get(event.sessionID)?.hidden
              if (hidden?.size) event.messages = without(event.messages, hidden).messages
            }),
          )
        yield* context.session.hook("retry", (event) =>
          Effect.sync(() => {
            const known = this.of(event.sessionID)
            const refused = known.refused || REFUSED.includes(event.error.type)
            known.refused = false
            if (event.decision.retry || !refused) return
            const { fresh = [], older = [] } = known.asked ?? {}
            const next = fresh.length ? fresh : older
            if (!next.length) {
              // It wasn't about them.
              for (const picture of known.tried) known.hidden.delete(picture)
              known.tried = []
              return
            }
            for (const picture of next) known.hidden.add(picture)
            known.tried.push(...next)
            event.decision = { retry: true, delay: 0 }
            // OpenCode keeps this with the retry, which is how the history hears of it.
            const error = event.error as { message: string }
            error.message = WITHOUT + error.message
          }),
        )
      }),
  }
}

/** Sees pictures in prompts and in what tools returned. */
function without(messages: SessionRequestMessage[], hidden: Set<string>) {
  const last = messages.findLastIndex(({ role }) => role === "assistant")
  const asked: Asked = { fresh: [], older: [], replies: messages.filter(({ role }) => role === "assistant").length }
  const isHidden = (picture: string, index: number) => {
    if (hidden.has(picture)) return true
    asked[index > last ? "fresh" : "older"].push(picture)
    return false
  }
  const shown = messages.map((message, index) => {
    let hides = false
    const content = message.content.map((part) => {
      if (part.type === "media" && part.media.mediaType.startsWith("image/")) {
        const { source } = part.media
        const picture = "data" in source ? nameOf(source.data) : undefined
        if (!picture || !isHidden(picture, index)) return part
        hides = true
        return { type: "text" as const, text: INSTEAD }
      }
      if (part.type !== "tool-result" || part.result.type !== "content") return part
      const text = isShared(part.name) ? INSTEAD_OF_SHARED : INSTEAD
      const value = part.result.value.map((item) =>
        item.type === "file" && item.mime.startsWith("image/") && isHidden(nameOf(item.uri), index)
          ? { type: "text" as const, text }
          : item,
      )
      return { ...part, result: { ...part.result, value } }
    })
    // Without the picture between them, some services get these texts as one.
    const apart = content.map((part, at) =>
      hides && at && part.type === "text" && !part.text.startsWith("\n") ? { ...part, text: `\n\n${part.text}` } : part,
    )
    return { ...message, content: apart } as SessionRequestMessage
  })
  return { messages: hidden.size ? shown : messages, asked }
}

/** Enough to tell the pictures of a session apart, without looking at all of each. */
const nameOf = (data: string | Uint8Array) => `${data.length} ${data.slice(-90).toString()}`
