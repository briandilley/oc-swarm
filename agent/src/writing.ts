// Texts that agents are still writing. OpenCode only keeps them once they are finished, so
// whoever starts to follow a session in between hears from here what it already says.

import type { OpenCode } from "@opencode/sdk/effect"
import { Effect, Stream } from "effect"

import { LONGEST_TEXT, textID } from "./entries"

export type Written = { id: string; text: string }
/** Everything that is being written in a session, or more of one of those texts. */
export type Writes = { type: "writing"; texts: Written[] } | ({ type: "more" } & Written)

export class Writing {
  private readonly sessions = new Map<string, Map<string, string>>()

  constructor(
    private readonly opencode: OpenCode.Interface,
    private readonly tell: (session: string, writes: Writes) => void,
  ) {}

  of = (session: string): Writes => ({
    type: "writing",
    texts: [...(this.sessions.get(session) ?? [])].map(([id, text]) => ({ id, text })),
  })

  watch = () =>
    Stream.runForEach(
      this.opencode.events.subscribe({
        types: [
          "session.text.delta",
          "session.reasoning.delta",
          "session.text.ended",
          "session.reasoning.ended",
          "session.retry.scheduled",
          "session.execution.succeeded",
          "session.execution.failed",
          "session.execution.interrupted",
        ],
      }),
      (event) =>
        Effect.sync(() => {
          if (!("sessionID" in event.data)) return
          const session = event.data.sessionID.slice("ses_".length)
          // Subagents have IDs that OpenCode chose, and nobody sees what they write.
          if (!session.includes("-")) return
          switch (event.type) {
            case "session.text.delta":
              return this.add(session, textID("text", event.data), event.data.delta)
            case "session.reasoning.delta":
              return this.add(session, textID("thinking", event.data), event.data.delta)
            // All of it follows as an entry.
            case "session.text.ended":
              return void this.sessions.get(session)?.delete(textID("text", event.data))
            case "session.reasoning.ended":
              return void this.sessions.get(session)?.delete(textID("thinking", event.data))
            case "session.retry.scheduled":
              // The agent writes it again from the start.
              this.sessions.delete(session)
              return this.tell(session, this.of(session))
          }
          // Entries don't wait for these, so the end of the turn may have been faster.
          const left = this.sessions.get(session)
          this.sessions.delete(session)
          if (left) this.tell(session, this.of(session))
        }),
    )

  private add(session: string, id: string, more: string) {
    const texts = this.sessions.get(session) ?? new Map<string, string>()
    this.sessions.set(session, texts)
    const before = texts.get(id)
    // The entry is cut there too.
    const text = more.slice(0, LONGEST_TEXT - (before?.length ?? 0))
    if (!text) return
    texts.set(id, (before ?? "") + text)
    this.tell(session, before === undefined ? this.of(session) : { type: "more", id, text })
  }
}
