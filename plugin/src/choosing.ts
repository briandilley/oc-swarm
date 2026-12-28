// Whether someone really chose a model in OpenCode's own list. OpenCode's server can't tell: a model also changes
// with a key, with `opencode --model`, or in another client, and all of that arrives in the same way.

import type { Context } from "@opencode/plugin/tui/context"
import { createEffect, createRoot, createSignal } from "solid-js"

import { PROVIDER } from "./native-session.ts"

/** Returns what to do before OpenCode opens its list. `tell` hears what the person chose there. */
export function onChoice({ keymap, ui }: Context, tell: (session: string, model: string) => void) {
  const [choosing, setChoosing] = createSignal<{ session: string; before?: string; isOpen?: true }>()
  const now = () => {
    const model = ui.model.current()
    return model?.providerID === PROVIDER ? model.modelID : undefined
  }
  const stop = createRoot((dispose) => {
    createEffect(() => {
      const [one, model, mode, page] = [choosing(), now(), keymap.mode.current(), ui.router.current()]
      if (!one) return
      if (page.type !== "session" || page.sessionID !== one.session) return void setChoosing(undefined)
      if (model && model !== one.before) {
        setChoosing(undefined)
        return tell(one.session, model)
      }
      if (mode !== "base") one.isOpen = true
      else if (one.isOpen) setChoosing(undefined)
    })
    return dispose
  })
  return { begin: (session: string) => void setChoosing({ session, before: now() }), stop }
}
