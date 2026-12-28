import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, onCleanup, Show } from "solid-js"

import { inLineAt } from "./conversation.ts"
import { State } from "./native-session.ts"

const OFTEN = 1_000

/** Says above the prompt that a session waits until a shared model has a free place. OpenCode itself
 * only shows that it is busy. */
export function Turn(props: { session: string }) {
  const context = usePlugin()
  const [place, setPlace] = createSignal(0)
  let asking = false
  const look = async () => {
    if (asking) return
    const { session } = props
    if (context.data.session.status(session) !== "running") return setPlace(0)
    asking = true
    // Without the plugin's other part, nothing here waits.
    // OpenCode starts the plugin's other part for each folder, and only the one there knows of it.
    const directory = context.data.session.get(session)?.location.directory
    const found = await context.client
      .rpc(State)
      .place({ session }, { location: { directory } })
      .catch(() => ({ place: 0 }))
    asking = false
    if (session === props.session) setPlace((found as { place: number }).place)
  }
  const timer = setInterval(() => void look(), OFTEN)
  onCleanup(() => clearInterval(timer))
  return (
    <Show when={place()}>
      <text fg={context.theme.text.muted}>{inLineAt(place())}. Esc twice leaves the line.</text>
    </Show>
  )
}
