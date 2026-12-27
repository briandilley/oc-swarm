import { useCallback, useEffect, useRef, useState } from "react"

import { open, Problem } from "./api"

export type Command = {
  id: number
  text: string
  output: { text: string; error: boolean }[]
  /** Older output was dropped to keep the page fast. */
  cut: boolean
  /** Missing while it runs. */
  end?: { exit: number } | { problem: string } | "canceled"
}

/** Quiet commands say from time to time that they are still running. */
type Event = { stdout: string } | { stderr: string } | { exit: number } | { problem: string } | { running: true }

const MOST_OUTPUT = 200_000
/** Browsers allow about six connections at once, and the page needs some too. */
export const MOST_AT_ONCE = 4

/** Runs commands in a sandbox. Leaving the page stops them. */
export function useCommands(sandbox: string) {
  const [commands, setCommands] = useState<Command[]>([])
  const running = useRef(new Map<number, AbortController>())
  const next = useRef(1)

  useEffect(() => {
    const all = running.current
    return () => {
      for (const controller of all.values()) controller.abort()
      all.clear()
      setCommands([])
    }
  }, [sandbox])

  const run = useCallback(
    async (text: string) => {
      const id = next.current++
      const controller = new AbortController()
      running.current.set(id, controller)
      const change = (update: (command: Command) => Command) =>
        setCommands((all) => all.map((command) => (command.id === id ? update(command) : command)))
      setCommands((all) => [{ id, text, output: [], cut: false }, ...all])
      let end: Command["end"] = { problem: "The connection to the server was lost, so the command was stopped." }
      try {
        const response = await open("POST", `/sandboxes/${sandbox}/commands`, { command: text }, controller.signal)
        end = (await follow(response, (output) => change((command) => append(command, output)))) ?? end
      } catch (error) {
        if (controller.signal.aborted) end = "canceled"
        else if (error instanceof Problem) end = { problem: error.message }
      }
      running.current.delete(id)
      change((command) => ({ ...command, end }))
    },
    [sandbox],
  )
  const cancel = useCallback((id: number) => running.current.get(id)?.abort(), [])
  return { commands, run, cancel }
}

/** Reads events until the last one, and shows output at most once per frame. */
async function follow(response: Response, show: (output: Command["output"]) => void) {
  const reader = response.body?.getReader()
  if (!reader) return undefined
  const lines = new TextDecoder()
  // Characters may be split between events.
  const decoders = { stdout: new TextDecoder(), stderr: new TextDecoder() }
  const decode = (stream: "stdout" | "stderr", data: string) =>
    decoders[stream].decode(
      Uint8Array.from(atob(data), (character) => character.charCodeAt(0)),
      { stream: true },
    )
  let rest = ""
  while (true) {
    const { done, value } = await reader.read()
    if (done) return undefined
    const parts = (rest + lines.decode(value, { stream: true })).split("\n")
    rest = parts.pop() ?? ""
    const output: Command["output"] = []
    let end: Command["end"]
    for (const line of parts) {
      const event = JSON.parse(line) as Event
      if ("stdout" in event) output.push({ text: decode("stdout", event.stdout), error: false })
      else if ("stderr" in event) output.push({ text: decode("stderr", event.stderr), error: true })
      else if (!("running" in event)) end = event
    }
    if (output.length) show(output)
    if (end) return end
    // Reading again only after drawing also slows down a command that prints too fast.
    if (output.length) await drawn()
  }
}

/** Hidden pages don't draw, so don't wait for that forever. */
const drawn = () =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, 100)
    requestAnimationFrame(() => {
      clearTimeout(timer)
      resolve()
    })
  })

function append(command: Command, more: Command["output"]): Command {
  const output = [...command.output]
  for (const { text, error } of more) {
    const last = output.at(-1)
    if (last?.error === error) output[output.length - 1] = { text: last.text + text, error }
    else output.push({ text, error })
  }
  let extra = output.reduce((total, { text }) => total + text.length, 0) - MOST_OUTPUT
  const cut = command.cut || extra > 0
  while (extra > 0 && output[0]) {
    const { text, error } = output[0]
    if (text.length <= extra) output.shift()
    else output[0] = { text: text.slice(extra), error }
    extra -= text.length
  }
  return { ...command, output, cut }
}
