import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createMemo, on, Show } from "solid-js"

import { useCurrent } from "./parts.tsx"
import { session } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"

/** Says above the prompt of a session on a machine that its sandbox is asleep, or which commands its agent left in the
 * background. While its agent works, the answer says that the sandbox wakes up. */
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
    const { sandboxNote, endedPrograms, background, stoppedBecause } = current.value ?? {}
    if (works() || stoppedBecause) return ""
    return [sandboxNote, sandboxNote && endedPrograms, background].filter(Boolean).join(" ")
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
