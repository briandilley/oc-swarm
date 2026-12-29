import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, on, Show } from "solid-js"

import type { Asks } from "./native-session.ts"
import { useClick } from "./parts.tsx"
import { ANSWER, type Swarm } from "./swarm.ts"
import { titleOf } from "./text.ts"

/** Says that an agent waits, below whatever the person does. It never takes what they type,
 * and stays until the question was answered. */
export function Banner(props: { swarm: Swarm }) {
  const { swarm } = props
  const context = usePlugin()
  // OpenCode's own form sends the answer to the plugin's other part, so the list here would only hear of it later.
  const forms = () => {
    const { local = "" } = swarm.native() ?? {}
    return { local, open: [...(context.data.session.form.list(local) ?? [])] }
  }
  createEffect(
    on(forms, (now, before) => {
      if (before?.local !== now.local) return
      for (const { id, metadata } of before.open) {
        const { asks } = (metadata?.swarm ?? {}) as { asks?: Asks }
        if (asks && !now.open.some((one) => one.id === id)) swarm.settled(asks.remote, (question) => question === asks.question)
      }
    }),
  )
  const what = () => {
    const [first, ...more] = swarm.elsewhere()
    if (!first) return ""
    if (more.length) return `Remote agents wait for ${more.length + 1} answers`
    return `A remote agent needs your answer: ${titleOf(first)} on ${first.machineName}`
  }
  // The key first answers what the session on the screen asks.
  const how = () =>
    swarm.elsewhere().length < swarm.asking().length
      ? "click"
      : (context.keymap.shortcuts(ANSWER)[0] ?? "/swarm-answer")
  return (
    <Show when={swarm.elsewhere().length}>
      <box
        flexDirection="row"
        height={1}
        flexShrink={0}
        paddingX={2}
        gap={2}
        backgroundColor={context.theme.text.feedback.warning.base}
        {...useClick(() => void swarm.answerNext())}
      >
        <text fg={context.theme.background.base} wrapMode="none" truncate flexShrink={1}>
          <b>{what()}</b>
        </text>
        <text fg={context.theme.background.base} flexShrink={0}>
          {how()} to see it
        </text>
      </box>
    </Show>
  )
}
