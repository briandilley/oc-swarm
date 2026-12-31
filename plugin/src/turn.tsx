import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createSignal, onCleanup, Show } from "solid-js"

import { inLineAt } from "./conversation.ts"
import type { Place } from "./line.ts"
import { State } from "./native-session.ts"
import { wholeIn } from "./reading.ts"
import type { Swarm } from "./swarm.ts"
import { worked } from "./text.ts"

const OFTEN = 1_000
const NOWHERE: Place = { place: 0, limited: false }

/** Says above the prompt that a session waits for a shared model, and why, or that its agent has worked for hours. OpenCode
 * itself only shows that it is busy. Also covers a question that is too long for OpenCode's terminal. */
export function Turn(props: { swarm: Swarm; session: string }) {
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
  // Before anyone can answer it here, because the end may not be on the screen.
  createEffect(() => {
    const whole = wholeIn(context.data.session.form.list(props.session))
    if (whole) props.swarm.read(props.session, whole)
  })
  const timer = setInterval(() => void look(), OFTEN)
  onCleanup(() => clearInterval(timer))
  const long = () => {
    const { swarm, session } = props
    if (context.data.session.status(session) !== "running") return
    const remote = swarm.native()?.remote
    return swarm.goingOn().find(({ sessionId }) => sessionId === remote)
  }
  return (
    <>
      <Show when={at().place}>
        <text fg={context.theme.text.muted}>{inLineAt(at().place, at().limited)}. Esc twice leaves the line.</text>
      </Show>
      <Show when={long()}>
        {(one) => (
          <text fg={context.theme.text.muted}>
            Has {worked(one().hours)}. Choose when you hear of that at {props.swarm.server}/new-sessions
          </text>
        )}
      </Show>
    </>
  )
}
