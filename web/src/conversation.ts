import { useEffect, useState } from "react"

import { EMPTY, follow, type Line } from "../../plugin/src/conversation"
import { open } from "./api"
import { batches } from "./lines"

export type { Item, Question, Settled, Tool } from "../../plugin/src/conversation"

/** Follows a session, and continues where it was after losing the connection. */
export function useConversation(session: string) {
  const [conversation, setConversation] = useState(EMPTY)
  useEffect(() => {
    const left = new AbortController()
    setConversation(EMPTY)
    const entries = async (after: number, signal: AbortSignal) =>
      batches<Line>(await open("GET", `/sessions/${session}/entries?after=${after}`, undefined, signal))
    follow(entries, left.signal, (change) => {
      if (!left.signal.aborted) setConversation(change)
    })
    return () => left.abort()
  }, [session])
  return conversation
}
