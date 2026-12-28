// Files that are dropped on the prompt of a session on a machine. Terminals paste their paths. OpenCode would
// attach pictures and PDFs, keep a copy of some in its history, and leave anything else as text.

import type { Context } from "@opencode/plugin/tui/context"
import type { PasteEvent } from "@opentui/core"

import { pathsIn } from "./paths.ts"

export type Dropped = { labels?: string; paths?: string[]; problem?: string }

/** How many files the message names. The others are only in the prompt. */
const NAMED = 3

/** Returns what to do when something is pasted. `drop` reads the files if the text is nothing but their paths. */
export function onDrop(
  { keymap, renderer, ui }: Context,
  session: () => string | undefined,
  drop: (what: { session: string; pasted: string; prompt: string }) => Promise<Dropped>,
) {
  let last: Promise<unknown> = Promise.resolve()
  let before = { pasted: "", labels: "" }
  return (event: PasteEvent) => {
    const editor = renderer.currentFocusedEditor
    const local = session()
    // Not in a dialog or a question of OpenCode.
    if (!local || !editor || event.defaultPrevented || keymap.mode.current() !== "base") return
    const pasted = new TextDecoder().decode(event.bytes)
    if (!pathsIn(pasted).length) return
    event.preventDefault()
    const insert = (text: string) => void (editor.isDestroyed || editor.insertText(text))
    last = last.then(async () => {
      const prompt = editor.isDestroyed ? "" : editor.plainText
      if (pasted === before.pasted && prompt.includes(before.labels)) return insert(pasted)
      const {
        labels,
        paths = [],
        problem,
      } = await drop({ session: local, pasted, prompt }).catch((): Dropped => ({
        problem: "The swarm's plugin in OpenCode's server doesn't answer. Try again in a moment.",
      }))
      if (problem) return ui.toast.show({ title: "Not added", message: problem, variant: "warning", duration: 10_000 })
      if (!labels) return insert(pasted)
      before = { pasted, labels }
      insert(`${labels} `)
      const more = paths.length > NAMED ? `\nand ${paths.length - NAMED} more` : ""
      // Which file it is, because a remote agent may have asked for this path.
      ui.toast.show({
        title: "Goes with your prompt, from this computer",
        message: `${paths.slice(0, NAMED).join("\n")}${more}\n\nDelete it to leave it out, or paste again if you meant the path.`,
        duration: 10_000,
      })
    })
  }
}
