// What changed where a session works since it started. OpenCode can only compare files
// on its own computer, and an image may not have Git. So this keeps a copy of how the
// workspace started, here, where the agent's commands can't change it.

import { structuredPatch } from "diff"
import { access, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { join, posix } from "node:path"

import { type File, listFiles, makeFolder, readFile as readFromSandbox, Refused } from "./helper"
import { directoryOf, type Place } from "./ids"

/** `patch` is missing if `note` says why. */
export type Change = {
  path: string
  kind: "new" | "changed" | "deleted"
  added: number
  removed: number
  patch?: string
  note?: string
}

export type Changes = {
  files: Change[]
  /** How many more files changed. */
  more: number
  /** How many files `.gitignore` leaves out, so nothing hides unnoticed. */
  ignored: number
}

/** How a workspace was when its session started. */
export type Start = {
  paths: string[]
  /** Returns nothing if it isn't there, is too large or isn't text. */
  read: (path: string) => Promise<string | undefined>
}

type Saved = {
  /** The version of each file, by its path. */
  files: Record<string, string>
  /** Where each link points. Missing in those from before this was saved. */
  links?: Record<string, string>
  /** Why there is nothing to compare with, if so. */
  problem?: string
}

const LARGEST = 512 * 1024
const MOST_KEPT = 256 * 1024 * 1024
const MOST_SHOWN = 300
/** In characters, for one file and for all. */
const LONGEST_PATCH = 400_000
const LONGEST_PATCHES = 4_000_000
/** Comparing very different files can take forever. In milliseconds, for one file and for all. */
const LONGEST_COMPARE = 500
const LONGEST_COMPARES = 4_000
/** From one link to the next. */
const MOST_LINKS = 5

const TOO_LARGE = "The changes to this file are too large to show here."
const NOT_READ = "This file is too large to show here, or can't be read."

export class Starts {
  private readonly recording = new Map<string, { work: Promise<void>; end: AbortController }>()

  constructor(private readonly folder: string) {}

  /** Whether this knows how the workspace of a session was. */
  has = (session: string) =>
    access(join(this.folder, session, "start.json")).then(
      () => true,
      () => false,
    )

  /**
   * Remembers how the workspace of a session is now, which can take minutes. Returns nothing
   * if that has begun already. If this daemon ends before it is done, it starts over.
   */
  record = (session: string, place: Place): Promise<void> | undefined => {
    if (this.recording.has(session)) return undefined
    const end = new AbortController()
    const work = this.copy(session, place, end.signal).finally(() => this.recording.delete(session))
    this.recording.set(session, { work, end })
    return work
  }

  forget = async (session: string) => {
    const recording = this.recording.get(session)
    recording?.end.abort()
    // Or it would write more after this.
    await recording?.work.catch(() => {})
    await rm(join(this.folder, session), { recursive: true, force: true })
  }

  private async read(session: string): Promise<Saved | undefined> {
    const text = await readFile(join(this.folder, session, "start.json"), "utf8").catch(() => undefined)
    return text === undefined ? undefined : JSON.parse(text)
  }

  private async copy(session: string, place: Place, signal: AbortSignal) {
    const folder = join(this.folder, session)
    // Left from an earlier attempt.
    await rm(folder, { recursive: true, force: true })
    await mkdir(folder, { recursive: true })
    const files = new Map<string, string>()
    const links = new Map<string, string>()
    let problem: string | undefined
    let kept = 0
    // There already, if the server cloned a repository into it.
    if (place.folder) await makeFolder(place)
    try {
      for await (const { path, link, version, contents } of listFiles(place, LARGEST, signal)) {
        signal.throwIfAborted()
        if (!version) continue
        files.set(path, version)
        if (link) links.set(path, contents?.toString() ?? "")
        if (!contents || kept + contents.length > MOST_KEPT) continue
        kept += contents.length
        await writeFile(join(folder, version), contents)
      }
    } catch (error) {
      // Anything else may work the next time.
      if (!(error instanceof Refused)) throw error
      problem = error.message
    }
    const start: Saved = {
      files: Object.fromEntries(files),
      links: Object.fromEntries(links),
      ...(problem ? { problem } : {}),
    }
    await writeFile(join(folder, "start.part"), JSON.stringify(start))
    // Last, so that it is only there once everything is.
    await rename(join(folder, "start.part"), join(folder, "start.json"))
  }

  /** Only knows what was in the workspace, so a link can't lead anywhere else. */
  at = async (session: string, folder: string | null): Promise<Start> => {
    const top = directoryOf({ folder })
    const { files, links = {} } = (await this.read(session)) ?? { files: {} }
    const [versions, targets] = [new Map(Object.entries(files)), new Map(Object.entries(links))]
    return {
      paths: [...versions.keys()],
      read: async (path) => {
        for (let count = 0; targets.has(path) && count < MOST_LINKS; count++)
          path = posix.relative(top, posix.resolve(top, posix.dirname(path), targets.get(path) ?? ""))
        const version = versions.get(path)
        const contents = version && !targets.has(path) ? await this.kept(session, version) : undefined
        return contents && text(contents)
      },
    }
  }

  /** Fails with `Refused` if they can't be compared. */
  changes = async (session: string, place: Place): Promise<Changes> => {
    // Sessions from before starts were recorded began with an empty workspace.
    const start = (await this.read(session)) ?? { files: {} }
    if (start.problem) throw new Refused(start.problem)
    const before = new Map(Object.entries(start.files))
    const now = new Map<string, File>()
    let ignored = 0
    for await (const file of listFiles(place)) {
      // Those that were there at the start count even if something ignores them now.
      if (file.version || before.has(file.path)) now.set(file.path, file)
      else ignored += 1
    }
    const changed = [...before].filter(([path, version]) => now.get(path)?.version !== version).map(([path]) => path)
    const depth = (path: string) => path.split("/").length
    // The deepest are the least likely to be the agent's own work, such as installed packages.
    const added = [...now.keys()].filter((path) => !before.has(path)).sort((a, b) => depth(a) - depth(b) || order(a, b))
    const all = [...changed.sort(order), ...added]
    const deadline = Date.now() + LONGEST_COMPARES
    let room = LONGEST_PATCHES
    const files: Change[] = []
    for (const path of all.slice(0, MOST_SHOWN).sort(order)) {
      const version = before.get(path)
      const file = now.get(path)
      const old = version === undefined ? Buffer.alloc(0) : await this.kept(session, version)
      const contents = !file ? Buffer.alloc(0) : file.link ? file.contents : await read(place, file)
      if (file && version !== undefined && !file.version && old && contents?.equals(old)) continue
      const change = compare(old, contents, Math.min(LONGEST_COMPARE, deadline - Date.now()))
      if ((change.patch?.length ?? 0) > Math.min(LONGEST_PATCH, room)) {
        delete change.patch
        change.note = TOO_LARGE
      }
      room -= change.patch?.length ?? 0
      files.push({ path, kind: !file ? "deleted" : version === undefined ? "new" : "changed", ...change })
    }
    return { files, more: Math.max(all.length - MOST_SHOWN, 0), ignored }
  }

  private kept(session: string, version: string) {
    return readFile(join(this.folder, session, version)).catch(() => undefined)
  }
}

const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

const read = (place: Place, { path, bytes }: File) =>
  bytes > LARGEST ? undefined : readFromSandbox(place, path, LARGEST)

type Compared = Pick<Change, "added" | "removed" | "patch" | "note">

function compare(before: Buffer | undefined, after: Buffer | undefined, millis: number): Compared {
  if (!before || !after) return { added: 0, removed: 0, note: NOT_READ }
  const [old, contents] = [text(before), text(after)]
  if (old === undefined || contents === undefined)
    return { added: 0, removed: 0, note: "This file isn't text, so it can't be shown." }
  const hunks =
    old && contents && millis > 0
      ? structuredPatch("", "", old, contents, "", "", { context: 3, timeout: millis })?.hunks
      : undefined
  const lines = hunks
    ? hunks.flatMap(({ oldStart, oldLines, newStart, newLines, lines }) => [
        `@@ -${oldStart},${oldLines} +${newStart},${newLines} @@`,
        ...lines,
      ])
    : [...whole("-", old), ...whole("+", contents)]
  const count = (sign: string) => lines.reduce((total, line) => total + Number(line.startsWith(sign)), 0)
  return { added: count("+"), removed: count("-"), patch: lines.join("\n") }
}

/** All of a text, as if every line is new or gone. */
function whole(sign: string, text: string) {
  if (!text) return []
  const lines = text.split("\n")
  const ended = lines.at(-1) === ""
  if (ended) lines.pop()
  return [...lines.map((line) => sign + line), ...(ended ? [] : ["\\ No newline at end of file"])]
}

function text(contents: Buffer) {
  if (contents.includes(0)) return undefined
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(contents)
  } catch {
    return undefined
  }
}
