import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createMemo, on, Show } from "solid-js"

import { useCurrent } from "./parts.tsx"
import { session } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"

/** How the server ends what it says about a prompt that waits. */
const TAKE_BACK = / To take it back, stop the session\.$/

/** Says above the prompt of a session on a machine that its sandbox is asleep, or which commands its agent left in the
 * background and what ended meanwhile. While its agent has a prompt, says what that waits for. The answer says that the
 * sandbox wakes up. */
export function Asleep(props: { swarm: Swarm }) {
  return (
    <Show when={props.swarm.native()?.remote} keyed>
      {(id: string) => <Sandbox swarm={props.swarm} id={id} local={props.swarm.native()!.local} />}
    </Show>
  )
}

function Sandbox({ swarm, id, local }: { swarm: Swarm; id: string; local: string }) {
  const context = usePlugin()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => session(access, id)), 5)
  const works = createMemo(() => context.data.session.status(local) === "running")
  createEffect(on(works, () => void refresh(), { defer: true }))
  const note = () => {
    const { sandboxNote, endedPrograms, background, stoppedBecause, problem, waiting = [] } = current.value ?? {}
    // It goes on by itself, or else the answer ends and says why.
    if (works() && problem) return `${problem.replace(TAKE_BACK, "")} ${waiting.length ? "Esc twice takes your prompt back." : "Esc twice stops the agent."}`
    if (works() || stoppedBecause) return ""
    // Esc does nothing while no answer is open.
    const runs = background && `${background}. Run /swarm-stop to end this.`
    return [sandboxNote, endedPrograms, runs].filter(Boolean).join(" ")
  }
  return (
    <Show when={note()}>
      <box paddingLeft={3} paddingRight={2} paddingBottom={1} flexShrink={0}>
        <text fg={context.theme.text.muted} wrapMode="word">
          {inLine(note())}
        </text>
      </box>
    </Show>
  )
}
