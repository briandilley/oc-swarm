import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, onCleanup, Show } from "solid-js"

import { inLineAt } from "./conversation.ts"
import type { Place } from "./line.ts"
import { State } from "./native-session.ts"

const OFTEN = 1_000
const NOWHERE: Place = { place: 0, limited: false }

/** Says above the prompt that a session waits for a shared model, and why. OpenCode itself
 * only shows that it is busy. */
export function Turn(props: { session: string }) {
  const context = usePlugin()
  const [at, setAt] = createSignal(NOWHERE)
  let asking = false
  const look = async () => {
    if (asking) return
    const { session } = props
    if (context.data.session.status(session) !== "running") return setAt(NOWHERE)
    asking = true
    // Without the plugin's other part, nothing here waits.
    // OpenCode starts the plugin's other part for each folder, and only the one there knows of it.
    const directory = context.data.session.get(session)?.location.directory
    const found = await context.client
      .rpc(State)
      .place({ session }, { location: { directory } })
      .catch(() => NOWHERE)
    asking = false
    if (session === props.session) setAt(found as Place)
  }
  const timer = setInterval(() => void look(), OFTEN)
  onCleanup(() => clearInterval(timer))
  return (
    <Show when={at().place}>
      <text fg={context.theme.text.muted}>{inLineAt(at().place, at().limited)}. Esc twice leaves the line.</text>
    </Show>
  )
}
