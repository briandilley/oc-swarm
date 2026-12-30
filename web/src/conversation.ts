import { useEffect, useState } from "react"

import { EMPTY, follow } from "../../plugin/src/conversation"
import { Link } from "../../plugin/src/link"
import { open } from "./api"
import { batches } from "./lines"

export type { Item, Question, Settled, Tool, Unasked } from "../../plugin/src/conversation"

/** Follows a session, and continues where it was after losing the connection. */
export function useConversation(session: string) {
  const [conversation, setConversation] = useState(EMPTY)
  const [lost, setLost] = useState(false)
  useEffect(() => {
    const left = new AbortController()
    setConversation(EMPTY)
    setLost(false)
    const link = new Link((lost) => !left.signal.aborted && setLost(lost))
    // Connections from before may be gone without saying so.
    window.addEventListener("online", () => link.wake(), { signal: left.signal })
    for (const reason of ["focus", "pointerdown", "keydown"]) window.addEventListener(reason, () => link.hurry(), { signal: left.signal })
    const entries = async (after: number, signal: AbortSignal) =>
      batches<unknown>(await open("GET", `/sessions/${session}/entries?after=${after}`, undefined, signal))
    follow(entries, link, left.signal, (change) => {
      if (!left.signal.aborted) setConversation(change)
    })
    return () => left.abort()
  }, [session])
  return { ...conversation, connected: !lost }
}
