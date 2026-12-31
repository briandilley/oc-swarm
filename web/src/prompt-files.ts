// The files that someone adds to a prompt. Each is sent as soon as it is there, and the prompt
// then only names them. The server deletes those that no prompt names after an hour.

import { useEffect, useRef, useState } from "react"

import { sendFile } from "./send-file"

const MOST = 10
const LARGEST = 200 * 1024 ** 2
/** A little less than the server keeps them. */
const KEPT_FOR = 55 * 60_000

export type Added = {
  id: string
  file: File
  state: "waiting" | "sending" | "done" | "failed"
  /** How many bytes left the browser. */
  sent: number
  /** Since when the server has it. */
  since?: number
  problem?: string
  /** Whether it can be sent again after it failed. */
  again?: boolean
}

export type PromptFiles = ReturnType<typeof usePromptFiles>

export function usePromptFiles() {
  const [files, setFiles] = useState<Added[]>([])
  const [problem, setProblem] = useState("")
  const sending = useRef<{ id: string; stop: AbortController }>(undefined)
  const change = (id: string, to: Partial<Added>) =>
    setFiles((all) => all.map((one) => (one.id === id ? { ...one, ...to } : one)))

  const next = files.find(({ state }) => state === "waiting")
  useEffect(() => {
    if (!next || sending.current) return
    const { id, file } = next
    const stop = new AbortController()
    sending.current = { id, stop }
    change(id, { state: "sending", sent: 0 })
    const address = `/api/prompt-files/${id}?${new URLSearchParams({ name: file.name })}`
    sendFile("PUT", address, file, stop.signal, (sent) => change(id, { sent })).then(({ status, problem, again }) => {
      sending.current = undefined
      change(id, status === 204 ? { state: "done", since: Date.now() } : { state: "failed", problem, again })
    })
  })
  useEffect(() => () => sending.current?.stop.abort(), [])

  return {
    files,
    problem,
    add: (more: File[]) => {
      const all = [...files.map(({ file }) => file), ...more]
      if (all.length > MOST) return setProblem(`A prompt can have up to ${MOST} files.`)
      if (all.reduce((total, { size }) => total + size, 0) > LARGEST)
        return setProblem(
          "The files of a prompt can have up to 200 MB together. Upload larger ones to the sandbox, and tell the agent where they are.",
        )
      setProblem("")
      setFiles((all) => [
        ...all,
        ...more.map((file) => ({ id: crypto.randomUUID(), file, state: "waiting" as const, sent: 0 })),
      ])
    },
    refuse: setProblem,
    remove: (id: string) => {
      if (sending.current?.id === id) sending.current.stop.abort()
      setProblem("")
      setFiles((all) => all.filter((one) => one.id !== id))
    },
    retry: (id: string) => change(id, { state: "waiting" }),
    /** Their prompt did, so only others stay. */
    arrived: (ids: string[]) => setFiles((all) => all.filter(({ id }) => !ids.includes(id))),
    /** Whether the prompt can go now. */
    ready: files.every(({ state }) => state === "done"),
    /** What the prompt names. Nothing if some have to be sent again first. */
    take: () => {
      const isOld = ({ since = 0 }: Added) => Date.now() - since > KEPT_FOR
      if (!files.some(isOld)) return files.map(({ id }) => id)
      setFiles((all) => all.map((one) => (isOld(one) ? { ...one, state: "waiting" } : one)))
      setProblem("The server doesn't keep files for long, so they are sent again. Then send your prompt.")
      return undefined
    },
  }
}

/** What someone dropped, or why it can't be added. */
export function dropped({ items, files }: DataTransfer): File[] | string {
  const isFolder = [...items].some((item) => item.webkitGetAsEntry()?.isDirectory)
  return isFolder ? "Folders can't be added to a prompt. Add the files in it." : [...files]
}
