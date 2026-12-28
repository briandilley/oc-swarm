// Whether someone really chose a model in OpenCode's own list. OpenCode's server can't tell: a model also changes
// with a key, with `opencode --model`, or in another client, and all of that arrives in the same way.

import type { Context } from "@opencode/plugin/tui/context"
import { createEffect, createRoot, createSignal } from "solid-js"

import { PROVIDER } from "./native-session.ts"

/** Returns what to do before OpenCode opens its list. `tell` hears what the person chose there. */
export function onChoice({ data, keymap, ui }: Context, tell: (session: string, model: string) => void) {
  const [choosing, setChoosing] = createSignal<{ session: string; before?: string | undefined; isOpen?: true }>()
  const now = () => {
    const model = ui.model.current()
    return model?.providerID === PROVIDER ? model.modelID : undefined
  }
  // Nothing while OpenCode still loads the session. That its model is known later isn't a choice.
  const before = (session: string) => {
    const own = data.session.get(session)?.model
    return own && (now() ?? (own.providerID === PROVIDER ? own.id : ""))
  }
  const over = () => void setChoosing(undefined)
  const stop = createRoot((dispose) => {
    createEffect(() => {
      const [one, model, mode, page] = [choosing(), now(), keymap.mode.current(), ui.router.current()]
      if (!one) return
      if (page.type !== "session" || page.sessionID !== one.session) return over()
      one.before ??= before(one.session)
      if (model && one.before !== undefined && model !== one.before) {
        over()
        return tell(one.session, model)
      }
      // The commands below the prompt have a mode too, and close right before the list opens.
      if (mode === "modal") one.isOpen = true
      // OpenCode sets the model before it closes the list. What comes after that is from a key, and may be a slip.
      else if (mode === "base" && one.isOpen) over()
    })
    return dispose
  })
  const begin = (session: string) => void setChoosing({ session, before: before(session) })
  // Until this plugin is there, OpenCode opens its list without asking it.
  const page = ui.router.current()
  if (page.type === "session" && keymap.mode.current() === "modal") begin(page.sessionID)
  return { begin, stop }
}
