// Keeps an Enter away from a list that opens while someone still types. `/swarm` shows its list once the server has
// answered, and the prompt works until then. An Enter for the prompt would open the first entry, which nobody has
// looked at.

import type { KeyEvent } from "@opentui/core"
import type { usePlugin } from "@opencode/plugin/tui"

/** How long no key was pressed before one can decide something, in milliseconds. Someone who still
 * types hasn't read it, so their keys were for something else. */
export const TOO_SOON = 500
const ENTERS = new Set(["return", "enter", "kpenter"])

/** Opens a list, and returns what the person chose. Whoever has typed something into its search looks at it already. */
export async function onceSeen<T>({ renderer }: Pick<ReturnType<typeof usePlugin>, "renderer">, open: () => Promise<T>): Promise<T> {
  const before = renderer.currentFocusedEditor
  const since = Date.now()
  const key = (event: KeyEvent) => {
    if (!ENTERS.has(event.name) || Date.now() - since >= TOO_SOON) return
    const search = renderer.currentFocusedEditor
    if (search && search !== before && search.plainText) return
    event.preventDefault()
    event.stopPropagation()
  }
  // Before all others, because OpenCode would have used the key by then.
  renderer.keyInput.prependListener("keypress", key)
  try {
    return await open()
  } finally {
    renderer.keyInput.off("keypress", key)
  }
}
