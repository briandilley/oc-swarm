import { usePlugin } from "@opencode/plugin/tui"
import { Show } from "solid-js"

import { useClick } from "./parts.tsx"
import type { Swarm } from "./swarm.ts"

/** Says on OpenCode's first screen that the plugin does nothing yet, and what helps. */
export function NotJoined(props: { swarm: Swarm }) {
  const context = usePlugin()
  return (
    <Show when={props.swarm.isOutside()}>
      <box flexDirection="row" flexShrink={0} paddingX={2} {...useClick(() => void props.swarm.open())}>
        <text fg={context.theme.text.muted} wrapMode="none" truncate>
          <span style={{ fg: context.theme.text.feedback.warning.base }}>●</span> This computer isn't connected to a swarm. Run{" "}
          <span style={{ fg: context.theme.text.base }}>/swarm</span> to join one.
        </text>
      </box>
    </Show>
  )
}
