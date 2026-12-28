// The files that go with the next prompt of each session. They are read when the person adds
// them, because a screenshot may be gone soon, and only sent together with the prompt.

import type { Context } from "@opencode/plugin/tui/context"
import { randomUUID } from "node:crypto"
import { homedir } from "node:os"
import { join } from "node:path"
import { createSignal } from "solid-js"

import { pictureInClipboard } from "./clipboard.ts"
import { contentsOf, find, type Found, LARGEST, looksSecret, MOST, nameOf, pathsIn, TOO_LARGE, TOO_MANY } from "./paths.ts"
import { type Access, Problem, sendFile } from "./server.ts"
import { inLine } from "./text.ts"

/** A little less than the server keeps a file that no prompt names. */
const KEPT_FOR = 55 * 60_000
/** Isn't from the server, and won't pass by itself. */
export const NEVER_ARRIVED = 499
const STOPPED = "You stopped this before it was sent. Press enter to send it."

export type Added = {
  id: string
  name: string
  contents: Uint8Array<ArrayBuffer>
  /** The same for all that were added at once. */
  together: string
  /** What the person pasted, if this was a path in it. */
  pasted?: string
  /** When the server got it. */
  since?: number
}

/** Where someone pasted something. */
type Field = {
  /** Whether it is still as it was right after that. */
  isCurrent: () => boolean
  /** Goes on there after a dialog. */
  focus: () => void
}

/** The files for one session, for its prompt box. */
export type Files = ReturnType<AddedFiles["of"]>

export class AddedFiles {
  private readonly context: Context
  private readonly added: () => ReadonlyMap<string, Added[]>
  private readonly setAdded: (added: ReadonlyMap<string, Added[]>) => void
  /** What ends the uploads that are going, by session. */
  private readonly going: () => ReadonlyMap<string, AbortController>
  private readonly setGoing: (going: ReadonlyMap<string, AbortController>) => void

  constructor(context: Context) {
    this.context = context
    ;[this.added, this.setAdded] = createSignal<ReadonlyMap<string, Added[]>>(new Map())
    ;[this.going, this.setGoing] = createSignal<ReadonlyMap<string, AbortController>>(new Map())
  }

  of(session: string) {
    return {
      all: () => this.all(session),
      sending: () => this.going().has(session),
      stop: () => this.going().get(session)?.abort(),
      paste: (text: string, from: Field) => this.paste(session, text, from),
      ask: () => this.ask(session),
      picture: () => this.picture(session),
      takeBack: () => this.takeBack(session),
    }
  }

  all = (session: string): Added[] => this.added().get(session) ?? []

  /** Adds the files if a text is nothing but their paths. Returns whether it did. */
  private async paste(session: string, text: string, from: Field) {
    for (const paths of pathsIn(text)) {
      const found = await find(paths)
      if (found) return from.isCurrent() && (await this.add(session, found, { ...from, pasted: text }))
    }
    return false
  }

  /** Has the person type a path. */
  private async ask(session: string) {
    let value = ""
    let mistake = ""
    for (;;) {
      const typed = await this.context.ui.dialog.prompt({
        title: "Which file should go with your prompt?",
        description: `${mistake}Enter its full path on this computer. You can also drop a file on the prompt.`,
        placeholder: join(homedir(), "error.log"),
        value,
      })
      if (!typed?.trim()) return
      value = typed
      const path = typed.trim().replace(/^~(?=[\\/])/, homedir())
      try {
        for (const paths of pathsIn(path)) {
          const found = await find(paths)
          if (found) return void (await this.add(session, found))
        }
        mistake = "There is no file with that path. Folders can't be added. "
      } catch (error) {
        if (!(error instanceof Problem)) throw error
        mistake = `${error.message} `
      }
    }
  }

  /** Adds the picture in the clipboard. Returns why there is none, if so. */
  private async picture(session: string): Promise<string | undefined> {
    if (this.context.renderer.capabilities?.remote)
      return "OpenCode runs on another computer here, and can't get a picture from your clipboard. Copy it there as a file, then press ctrl+l."
    const picture = await pictureInClipboard(this.room(session))
    if (picture === "none") return "There is no picture in the clipboard."
    if (picture === "large") return TOO_LARGE
    if (picture === "unreachable")
      return "There is no picture in the clipboard, or OpenCode can't get it. You can save it as a file, then drop that here or press ctrl+l."
    this.put(session, [{ id: randomUUID(), ...picture, together: randomUUID() }])
    return
  }

  /** How many bytes can still be added. */
  private room = (session: string) => this.all(session).reduce((left, { contents }) => left - contents.length, LARGEST)

  private put(session: string, more: Added[]) {
    const all = [...this.all(session), ...more]
    if (all.length > MOST) throw new Problem(TOO_MANY)
    if (more.reduce((left, { contents }) => left - contents.length, this.room(session)) < 0) throw new Problem(TOO_LARGE)
    this.change(session, all)
  }

  private async add(session: string, found: Found[], from?: Field & { pasted: string }) {
    if (this.all(session).length + found.length > MOST) throw new Problem(TOO_MANY)
    const secret = found.filter(looksSecret)
    if (secret.length && !(await this.isMeant(secret).finally(from?.focus))) return false
    const together = randomUUID()
    const more: Added[] = []
    let room = this.room(session)
    for (const file of found) {
      const contents = await contentsOf(file, room)
      room -= contents.length
      more.push({ id: randomUUID(), name: nameOf(file), contents, together, ...(from && { pasted: from.pasted }) })
    }
    // The person went on typing meanwhile.
    if (from && !from.isCurrent()) return false
    this.put(session, more)
    return true
  }

  /** Enter alone isn't an answer, because it may have been for the prompt. */
  private async isMeant(files: Found[]) {
    const list = files.map(({ path, real }) => `${inLine(path)}${real === path ? "" : `\nwhich is ${inLine(real)}`}`)
    const answer = await this.context.ui.dialog.prompt({
      title: files.length === 1 ? "Does this file hold secrets?" : "Do these files hold secrets?",
      description:
        `${list.join("\n")}\n\nBy the name or folder, it may be a key or a password. The agent can read what you add, ` +
        "and its AI service may get it.\n\nType yes to add it anyway.",
    })
    return answer?.trim().toLowerCase() === "yes"
  }

  /** Removes what was added last. Returns the paths that the person pasted for it, if so. */
  private takeBack(session: string) {
    const all = this.all(session)
    const last = all.at(-1)
    this.change(session, all.filter(({ together }) => together !== last?.together))
    return last?.pasted
  }

  /** Sends what the server doesn't have yet. Returns what the prompt has to name. */
  async send(session: string, ask: (request: (access: Access) => Promise<void>, stop: AbortSignal) => Promise<void>) {
    const files = this.all(session)
    const missing = files.filter(({ since }) => since === undefined || Date.now() - since > KEPT_FOR)
    if (missing.length) {
      const stop = new AbortController()
      this.setGoing(new Map(this.going()).set(session, stop))
      try {
        for (const file of missing) {
          const send = (access: Access) =>
            sendFile(access, file, stop.signal).catch((error) => {
              throw stop.signal.aborted ? new Problem(STOPPED, NEVER_ARRIVED) : error
            })
          await ask(send, stop.signal)
          this.mark(session, [file.id], Date.now())
        }
      } finally {
        this.setGoing(new Map([...this.going()].filter(([one]) => one !== session)))
      }
    }
    return files.map(({ id }) => id)
  }

  /** The server may not have them any more, so the next attempt sends them again. */
  sendAgain = (session: string, ids: string[]) => this.mark(session, ids, undefined)

  private mark(session: string, ids: string[], since: number | undefined) {
    this.change(session, this.all(session).map((one) => {
      if (!ids.includes(one.id)) return one
      const { since: _, ...file } = one
      return since === undefined ? file : { ...file, since }
    }))
  }

  /** Their prompt arrived. */
  arrived = (session: string, ids: string[]) =>
    this.change(session, this.all(session).filter(({ id }) => !ids.includes(id)))

  forgetAll() {
    for (const stop of this.going().values()) stop.abort()
    this.setAdded(new Map())
  }

  private change(session: string, files: Added[]) {
    const all = new Map(this.added())
    if (files.length) all.set(session, files)
    else all.delete(session)
    this.setAdded(all)
  }
}
