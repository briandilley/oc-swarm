import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, on, Show } from "solid-js"

import { titleWithBot } from "./bots.ts"
import type { Asks } from "./native-session.ts"
import { useClick } from "./parts.tsx"
import { aboutLong, ANSWER, type Swarm } from "./swarm.ts"
import { titleOf, worked } from "./text.ts"

/** Says that an agent waits or has worked for hours, below whatever the person does. It never takes what they type,
 * and stays until the question was answered or the session opened. */
export function Banner(props: { swarm: Swarm }) {
  const { swarm } = props
  const context = usePlugin()
  const formsIn = (local: string) => ({ local, open: [...(swarm.formsOf(local) ?? [])] })
  const forms = () => formsIn(swarm.native()?.local ?? "")
  // OpenCode's own form sends the answer to the plugin's other part, so the list here would only hear of it later. OpenCode 2.6.7
  // has no event for a form that a plugin made or closed, but its list of them is right.
  createEffect(
    on(
      () => formsIn(swarm.localHere()),
      (now, before) => {
        if (before?.local !== now.local) return
        const isIn = (all: typeof now.open, id: string) => all.some((one) => one.id === id)
        for (const { id } of before.open) if (!isIn(now.open, id)) void swarm.closed(now.local, id)
        for (const { id, metadata } of now.open) {
          const { asks } = (metadata?.swarm ?? {}) as { asks?: Asks }
          if (asks && !isIn(before.open, id)) swarm.asksAgain(asks)
        }
      },
    ),
  )
  // They went there. What comes while a session is open counts once they do something.
  createEffect(on(() => swarm.native()?.remote, (session) => swarm.looksAt(session)))
  /** OpenCode shows it instead of the prompt, so it waits while someone types there. */
  const isHeld = () => {
    const { local, open } = forms()
    return open.length > (context.data.session.form.list(local)?.length ?? 0)
  }
  const what = () => {
    if (isHeld()) return "This session has a question for you"
    const [first, ...more] = swarm.elsewhere()
    if (!first) {
      const all = swarm.unseen()
      const [longest] = all
      if (!longest) return ""
      if (all.length > 1) return aboutLong(all)
      return `An agent has ${worked(longest.hours)}: ${titleWithBot(longest)} on ${longest.machineName}`
    }
    if (more.length) return `Remote agents wait for ${more.length + 1} answers`
    return `A remote agent needs your answer: ${titleOf(first)} on ${first.machineName}`
  }
  // The key first answers what the session on the screen asks.
  const how = () => {
    if (isHeld()) return "stop typing to see it"
    const isHereToo = swarm.elsewhere().length < swarm.asking().length
    return `${isHereToo ? "click" : (context.keymap.shortcuts(ANSWER)[0] ?? "/swarm-answer")} to see it`
  }
  const open = () => (isHeld() || swarm.elsewhere().length ? swarm.answerNext() : swarm.openLongest())
  return (
    <Show when={isHeld() || swarm.elsewhere().length || swarm.unseen().length}>
      <box
        flexDirection="row"
        height={1}
        flexShrink={0}
        paddingX={2}
        gap={2}
        backgroundColor={context.theme.text.feedback.warning.base}
        {...useClick(() => void open())}
      >
        <text fg={context.theme.background.base} wrapMode="none" truncate flexShrink={1}>
          <b>{what()}</b>
        </text>
        <text fg={context.theme.background.base} flexShrink={0}>
          {how()}
        </text>
      </box>
    </Show>
  )
}
