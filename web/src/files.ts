import { useMutation } from "@tanstack/react-query"
import { useEffect, useRef, useState } from "react"

import { inLine } from "../../plugin/src/text"
import { client, request } from "./api"
import { sendFile } from "./send-file"

export type Kind = "file" | "folder" | "link" | "other" | "missing"
/** Something in a folder. */
export type Entry = {
  /** Only to show. Hidden characters in it are spelled out. */
  name: string
  /** To ask for it. `%` and whatever isn't text are written as `%` and a number. */
  path: string
  kind: Kind
  bytes: number
  changedAt: string | null
  version: string
  /** Where a link points, and what is there. */
  target: string | null
  targetKind: Kind | null
}
export type Folder = {
  entries: Entry[]
  /** All that fit the search, without those that stay hidden. */
  total: number
  hidden: number
  more: boolean
}
/** About anything that isn't a folder, only what it is. */
export type Listing = Folder | { file: Entry }
/** What a page shows of a file. `nothing` says why it shows nothing. */
export type View = {
  file: Entry
  text?: string
  /** Whether all of it was text. */
  exact?: boolean
  picture?: { width: number; height: number }
  nothing?: string
}
/** A folder that can be downloaded for a short time. */
export type Prepared = {
  id: string
  files: number
  bytes: number
  hidden: number
  /** Whether there may be more, because it is too much to look at. */
  moreHidden: boolean
  leftOut: { name: string; why: string }[]
  leftOutCount: number
}
export type Progress =
  | { state: "ready" }
  | { state: "running"; bytes: number }
  /** What isn't in it can be more than when it was counted. */
  | { state: "done"; bytes: number; leftOut: number }
  | { state: "cutOff"; problem: string }

type Started = { state: "waiting" | "started" } | { state: "refused"; problem: string }

/** Where sessions work, and commands start. */
export const WORKSPACE = "/workspace"
const LARGEST_UPLOAD = 1024 ** 3
/** In bytes, as long as Linux allows. */
const LONGEST_NAME = 255

/** How the server writes a name. */
const written = (name: string) => name.replace(/[%\p{Cc}]/gu, encodeURIComponent)
/** A part of such a path, as people read it. */
export function readable(part: string) {
  try {
    return inLine(decodeURIComponent(part))
  } catch {
    return inLine(part)
  }
}
export const inFolder = (folder: string, name: string) => `${folder === "/" ? "" : folder}/${written(name)}`

/** The page with the files. A session is where the way back leads. */
export const filesPage = (sandbox: string, path = WORKSPACE, session?: string | null) =>
  `/sandboxes/${sandbox}/files?${new URLSearchParams({ path, ...(session ? { session } : {}) })}`
export const filesApi = (sandbox: string, what: "" | "/view" | "/picture" | "/download", asked: Record<string, string>) =>
  `/sandboxes/${sandbox}/files${what}?${new URLSearchParams(asked)}`

/**
 * Longer than the server waits: 45 seconds until a stuck host opens the way to the sandbox
 * (`OPEN_TIMEOUT`), and 30 for the first answer of the sandbox (`SILENCE`).
 */
const LONGEST_START = 80_000

/**
 * A link that saves what it leads to, and says why if the server refuses. `download` keeps the
 * browser on the page. Without it, iPhones end uploads as soon as someone taps the link.
 */
export function useDownload(address: string) {
  // The browser doesn't tell the page about the answer.
  const start = useMutation<void, Error, string>({
    mutationFn: async (attempt) => {
      const end = Date.now() + LONGEST_START
      while (Date.now() < end) {
        const answer = await request<Started>("GET", `/download-attempts/${attempt}`)
        if (answer.state === "started") return
        if (answer.state === "refused") throw new Error(answer.problem)
        await new Promise((wake) => setTimeout(wake, 500))
      }
      throw new Error("This download didn't start. Try again.")
    },
  })
  return {
    problem: start.error?.message,
    link: {
      href: `/api${address}`,
      download: true,
      // The browser reads the link after this. Each tap has its own number, so that the page
      // always hears about the last one.
      onClick: ({ currentTarget }: { currentTarget: HTMLAnchorElement }) => {
        const attempt = crypto.randomUUID()
        currentTarget.href = `/api${address}${address.includes("?") ? "&" : "?"}attempt=${attempt}`
        start.mutate(attempt)
      },
    },
  }
}

export type Upload = {
  id: number
  file: File
  folder: string
  state: "waiting" | "sending" | "asks" | "done" | "failed" | "canceled"
  /** How many bytes left the browser. */
  sent: number
  /** What the person wants to do about a file with the same name. */
  choice?: { replace: string } | { keepBoth: "true" }
  exists?: Entry
  /** What it is called now, which can be another name. */
  name?: string
  problem?: string
  /** Whether it can be sent again after it failed. */
  again?: boolean
  /** Whether an attempt that failed may have arrived after all. */
  mayBeThere?: boolean
}
type Outcome = Pick<Upload, "state" | "exists" | "name" | "problem" | "again" | "mayBeThere">

/** Sends files one after another. They stop when the page closes, and then leave nothing behind. */
export function useUploads(sandbox: string) {
  const [uploads, setUploads] = useState<Upload[]>([])
  const sending = useRef<{ id: number; stop: AbortController }>(undefined)
  const count = useRef(0)
  const change = (id: number, to: Partial<Upload>) =>
    setUploads((all) => all.map((one) => (one.id === id ? { ...one, ...to } : one)))

  const next = uploads.find(({ state }) => state === "waiting")
  useEffect(() => {
    if (!next || sending.current) return
    const { id } = next
    const stop = new AbortController()
    sending.current = { id, stop }
    change(id, { state: "sending", sent: 0 })
    send(sandbox, next, stop.signal, (sent) => change(id, { sent })).then((outcome) => {
      sending.current = undefined
      change(id, outcome)
      // Someone who has to decide about a file looks at what is there first.
      if (outcome.state === "done" || outcome.state === "asks") client.invalidateQueries({ queryKey: ["files", sandbox] })
    })
  })
  useEffect(() => () => sending.current?.stop.abort(), [])

  return {
    uploads,
    add: (files: File[], folder: string) =>
      setUploads((all) => [
        ...all.filter(({ state }) => state !== "done" && state !== "canceled"),
        ...files.map((file) => ({ id: (count.current += 1), file, folder, state: "waiting" as const, sent: 0 })),
      ]),
    answer: (id: number, choice: NonNullable<Upload["choice"]>) =>
      change(id, { state: "waiting", choice, mayBeThere: false }),
    /** Forgets what the person chose. It was about what was there then, which may be this file by now. */
    retry: (id: number) => change(id, { state: "waiting", choice: undefined }),
    cancel: (id: number) => {
      if (sending.current?.id === id) sending.current.stop.abort()
      else change(id, { state: "canceled" })
    },
    clear: () => setUploads((all) => all.filter(({ state }) => ["waiting", "sending", "asks"].includes(state))),
  }
}

async function send(sandbox: string, upload: Upload, signal: AbortSignal, progress: (sent: number) => void): Promise<Outcome> {
  const { file, folder, choice } = upload
  if (file.size > LARGEST_UPLOAD) return { state: "failed", problem: "A file can have up to 1 GB." }
  if (new TextEncoder().encode(file.name).length > LONGEST_NAME)
    return { state: "failed", problem: "This name is too long. Give the file a shorter one, and choose it again." }
  if (!choice) {
    // Asks before all of it is sent for nothing. The server checks again.
    const path = inFolder(folder, file.name)
    const there = await request<Listing>("GET", filesApi(sandbox, "", { path })).catch(() => undefined)
    if (signal.aborted) return { state: "canceled" }
    if (there && !("file" in there)) return { state: "failed", problem: "There is already a folder with this name." }
    if (there) return { state: "asks", exists: there.file }
  }
  const address = `/api${filesApi(sandbox, "", { path: folder, name: file.name, ...choice })}`
  const sent = await sendFile<{ file: Entry; exists: Entry }>("POST", address, file, signal, progress)
  const { status, answer, problem, again, whole } = sent
  if (signal.aborted) return { state: "canceled" }
  if (status === 200 && answer.file) return { state: "done", name: answer.file.name }
  if (answer.exists) return { state: "asks", exists: answer.exists }
  return { state: "failed", problem, again, ...(again && whole ? { mayBeThere: true } : {}) }
}
