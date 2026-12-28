// How the swarm answers a request for a shared model: with a line of JSON now and then while others
// are first, then one with the status, and then what the model server said, exactly as it is. So
// nothing on the way gives up, however long that takes. The agent's daemon uses this file too.

import { setTimeout as sleep } from "node:timers/promises"

type Line = { waiting: number; limited?: boolean } | { status: number; type: string }

/** How long to try again after the swarm was heard last, in milliseconds. It may be updating. */
const LONGEST_AWAY = 60_000
const REST = 2_000
const LONGEST_LINE = 10_000
const NEW_LINE = 10

type Asking = {
  ask: () => Promise<Response>
  /** Whether the same may work later. */
  passes: (error: unknown) => boolean
  left: AbortSignal
  /** Hears one's place in line, or 0 once it's one's turn, and whether only one's own limit is why. */
  at?: (place: number, limited: boolean) => void
  /** Called once the last part of the answer was read, or nobody wants more of it. */
  over: () => void
}

/**
 * Waits for one's turn, and returns an ordinary answer. If the connection breaks while others are
 * still first, no model has seen the request yet, so it is sent again.
 */
export async function answerOf({ ask, passes, left, at, over }: Asking) {
  let inLine = false
  let heard = 0
  for (;;) {
    try {
      const reader = (await ask()).body!.getReader()
      let some: Uint8Array = new Uint8Array()
      for (;;) {
        const end = some.indexOf(NEW_LINE)
        if (end < 0) {
          const { done, value } = await reader.read()
          if (done || some.length > LONGEST_LINE) throw new Error("The swarm's answer ended too early.")
          some = Buffer.concat([some, value])
          continue
        }
        const line = JSON.parse(new TextDecoder().decode(some.subarray(0, end))) as Line
        some = some.subarray(end + 1)
        if ("status" in line)
          return new Response(rest(some, reader, over), { status: line.status, headers: { "content-type": line.type } })
        inLine = line.waiting > 0
        at?.(line.waiting, line.limited === true)
        heard = Date.now()
      }
    } catch (error) {
      if (left.aborted || !inLine || !passes(error) || Date.now() - heard > LONGEST_AWAY) throw error
    }
    await sleep(REST, undefined, { signal: left })
  }
}

const rest = (some: Uint8Array, reader: ReadableStreamDefaultReader<Uint8Array>, over: () => void) =>
  new ReadableStream<Uint8Array>({
    start: (controller) => void (some.length && controller.enqueue(some)),
    pull: async (controller) => {
      const { done, value } = await reader.read().catch(() => {
        over()
        throw new Error("The connection to the swarm broke in the middle of the answer. Write “go on” to continue.")
      })
      if (!done) return controller.enqueue(value)
      over()
      controller.close()
    },
    cancel: (reason) => {
      over()
      return reader.cancel(reason)
    },
  })
