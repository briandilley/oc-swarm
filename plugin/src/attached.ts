// The files that people attach to prompts of sessions on a machine. OpenCode asks a plugin before it opens
// any of them, so they are read here and go to the server. OpenCode would keep each one in its own database
// for good, also after its session is deleted.

import { realpath } from "node:fs/promises"
import { basename, extname } from "node:path"
import { fileURLToPath } from "node:url"

import {
  contentsOf,
  find,
  type Found,
  LARGEST,
  looksSecret,
  MOST,
  nameOf,
  pathsIn,
  TOO_LARGE,
  TOO_MANY,
} from "./paths.ts"
import { Problem } from "./server.ts"
import { inLine } from "./text.ts"

export type Attached = {
  name: string
  contents: Uint8Array<ArrayBuffer>
  /** Where it is, if its name or folder often belongs to secrets. */
  secret?: string
}
/** One that was dropped on the prompt, and what stands for it there. */
type Dropped = Attached & { label: string }
/** As OpenCode's clients name one: by its address on this computer, or with everything in it. */
export type OpenCodeFile = {
  uri: string
  name?: string
  source?: { type: string; uri?: string }
  mention?: { start: number; end: number; text: string }
}

const LABELS = /\[File \d+: [^\]\n]+\]/g
const ENDINGS: Record<string, string> = {
  "application/pdf": ".pdf",
  "image/gif": ".gif",
  "image/jpeg": ".jpg",
  "image/png": ".png",
  "image/webp": ".webp",
  "text/plain": ".txt",
}

/** How much may wait here together. Files can stay for long, such as when someone never sends the prompt. */
const ROOM = 5 * LARGEST

export class AttachedFiles {
  /** By session. */
  private readonly dropped = new Map<string, Dropped[]>()
  /** By prompt. */
  private readonly taken = new Map<string, { session: string; files: Attached[] }>()
  private readonly room: number
  private count = 0

  constructor(room = ROOM) {
    this.room = room
  }

  /**
   * Reads files that were dropped on the prompt of a session, because a screenshot may be gone soon. Returns
   * what stands for them in the prompt and where they are, or nothing if what was pasted isn't only paths of files.
   */
  async drop(
    session: string,
    pasted: string,
    prompt: string,
  ): Promise<{ labels: string; paths: string[] } | undefined> {
    for (const paths of pathsIn(pasted)) {
      const found = await find(paths)
      if (!found) continue
      // Whoever deletes such a label doesn't want to send its file.
      const before = (this.dropped.get(session) ?? []).filter(({ label }) => prompt.includes(label))
      if (before.length + found.length > MOST) throw new Problem(TOO_MANY)
      let room = before.reduce((left, { contents }) => left - contents.length, LARGEST)
      const more: Dropped[] = []
      for (const file of found) {
        const one = await opened(file, room)
        room -= one.contents.length
        this.count += 1
        more.push({ ...one, label: `[File ${this.count}: ${inLine(one.name).replace(/[[\]]/g, "-")}]` })
      }
      // As the newest.
      this.dropped.delete(session)
      this.dropped.set(session, [...before, ...more])
      this.makeRoom(session)
      return { labels: more.map(({ label }) => label).join(" "), paths: found.map(whereIs) }
    }
    return
  }

  /** Reads what goes with a prompt, and keeps it until that is sent. Returns the names. */
  async take(
    session: string,
    message: string,
    { text, files = [] }: { text: string; files?: readonly OpenCodeFile[] },
  ): Promise<string[]> {
    const labels = [...new Set(text.match(LABELS))]
    if (labels.length + files.length > MOST) throw new Problem(TOO_MANY)
    const dropped = this.dropped.get(session) ?? []
    const all: Attached[] = labels.map((label) => {
      const file = dropped.find((one) => one.label === label)
      if (!file)
        throw new Problem(
          `${label} isn't here any more. Take this out of your prompt, and then drop the file again if it should go.`,
        )
      return file
    })
    let room = all.reduce((left, { contents }) => left - contents.length, LARGEST)
    if (room < 0) throw new Problem(TOO_LARGE)
    for (const file of files) {
      const one = await read(file, room)
      room -= one.contents.length
      all.push(one)
    }
    if (all.length) this.taken.set(message, { session, files: all })
    this.makeRoom(session, message)
    return all.map(({ name }) => name)
  }

  /** What goes with a prompt, unless OpenCode restarted since, or there was no more room for it. */
  of = (message: string) => this.taken.get(message)?.files

  /** Forgets the oldest files if there are too many, first those that are on no prompt yet. */
  private makeRoom(session: string, message?: string) {
    const isFull = () => {
      const all = new Set([...this.dropped.values(), ...[...this.taken.values()].map(({ files }) => files)].flat())
      return [...all].reduce((sum, { contents }) => sum + contents.length, 0) > this.room
    }
    for (const one of [...this.dropped.keys()]) if (one !== session && isFull()) this.dropped.delete(one)
    for (const one of [...this.taken.keys()]) if (one !== message && isFull()) this.taken.delete(one)
  }

  /** The session was deleted. */
  leave(session: string) {
    this.dropped.delete(session)
    for (const [message, one] of [...this.taken]) if (one.session === session) this.taken.delete(message)
  }

  /** Its prompt arrived, or never will. In the second case, its text can still be sent again with what was dropped. */
  forget(session: string, message: string, arrived: boolean) {
    const files = this.of(message) ?? []
    this.taken.delete(message)
    if (!arrived) return
    const left = (this.dropped.get(session) ?? []).filter((one) => !files.includes(one))
    if (left.length) this.dropped.set(session, left)
    else this.dropped.delete(session)
  }
}

async function opened(file: Found, room: number): Promise<Attached> {
  const contents = await contentsOf(file, room)
  return { name: nameOf(file), contents, ...(looksSecret(file) && { secret: whereIs(file) }) }
}

const whereIs = ({ path, real }: Found) => (real === path ? inLine(path) : `${inLine(path)}, which is ${inLine(real)}`)

/** Reads a file as OpenCode's clients attach it. */
async function read({ uri, name, source, mention }: OpenCodeFile, room: number): Promise<Attached> {
  const called = inLine(name ?? mention?.text ?? "") || "This file"
  if (mention?.text.startsWith("@"))
    throw new Problem(
      `${inLine(mention.text)} is on this computer, and the remote agent works on another one. To send a file, drop it on the prompt. ` +
        "To name one on the machine, write its path without @.",
    )
  if (uri.startsWith("data:")) {
    const path = source?.uri?.startsWith("file:") ? fileOf(source.uri) : undefined
    const plain = basename(name || path || "file")
    const ending = extname(plain) ? "" : (ENDINGS[uri.slice(5, uri.search(/[;,]/)).toLowerCase()] ?? "")
    const found = path ? { path, real: await realpath(path).catch(() => path) } : { path: plain, real: plain }
    const contents = contentsIn(uri, called, room)
    return { name: `${plain}${ending}`, contents, ...(looksSecret(found) && { secret: whereIs(found) }) }
  }
  const path = uri.startsWith("file:") && !/[?#]/.test(uri) ? fileOf(uri) : undefined
  if (!path) throw new Problem(`${called} can't be sent like this. Attach the whole file again.`)
  const [found] = (await find([path])) ?? []
  if (!found) throw new Problem(`${called} isn't a file that OpenCode can read here. Folders can't be sent.`)
  return opened(found, room)
}

/** The path in an address, if it is an ordinary one on this computer. */
function fileOf(uri: string): string | undefined {
  try {
    const [paths] = pathsIn(fileURLToPath(uri))
    return paths?.length === 1 ? paths[0] : undefined
  } catch {
    return
  }
}

function contentsIn(uri: string, name: string, room: number): Uint8Array<ArrayBuffer> {
  const start = uri.indexOf(",")
  const text = uri.slice(start + 1)
  const encoded = /;base64$/i.test(uri.slice(0, start))
  // Before it takes the memory.
  if (encoded && text.length * 0.75 > room + 2) throw new Problem(TOO_LARGE)
  let contents: Uint8Array<ArrayBuffer>
  try {
    contents = new Uint8Array(encoded ? Buffer.from(text, "base64") : Buffer.from(decodeURIComponent(text)))
  } catch {
    throw new Problem(`${name} is damaged, so it can't be sent.`)
  }
  if (start < 0) throw new Problem(`${name} is damaged, so it can't be sent.`)
  if (contents.length > room) throw new Problem(TOO_LARGE)
  return contents
}
