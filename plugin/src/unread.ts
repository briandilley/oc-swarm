// Keeps keys away from a question that people can't have read yet. OpenCode's terminal shows a new one as soon as it
// knows it, and also in the place of the one before. An Enter for that one, or for a prompt, would then allow
// something that nobody has looked at.

import type { usePlugin } from "@opencode/plugin/tui"
import type { KeyEvent } from "@opentui/core"

type Context = Pick<ReturnType<typeof usePlugin>, "data" | "keymap" | "renderer" | "ui">

/** How long a question has to be on the screen without any key before it gets one, in milliseconds. */
const LONG_ENOUGH = 1_000
/** How often to look which one is there. A key also looks. */
const OFTEN = 100
/** What OpenCode calls it while a question gets the keys. */
const ASKING = "form"

/** Does this for the sessions that are `ours`, until `left`. */
export function keepUnread({ data, keymap, renderer, ui }: Context, ours: () => boolean, left: AbortSignal) {
  let shown: string | undefined
  let read = false
  let since = 0
  const look = () => {
    const route = ui.router.current()
    const now = route.type === "session" && ours() ? data.session.form.list(route.sessionID)?.[0]?.id : undefined
    if (now !== shown) {
      shown = now
      read = false
      since = Date.now()
    }
    if (Date.now() - since >= LONG_ENOUGH) read = true
  }
  const keep = (event: KeyEvent) => {
    look()
    if (!shown || read) return
    since = Date.now()
    if (event.ctrl || event.meta || keymap.mode.current() !== ASKING) return
    event.preventDefault()
    event.stopPropagation()
  }
  // Before all others, because OpenCode would have used the key by then.
  renderer.keyInput.prependListener("keypress", keep)
  const timer = setInterval(look, OFTEN)
  left.addEventListener("abort", () => {
    clearInterval(timer)
    renderer.keyInput.off("keypress", keep)
  })
}
