import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createSignal, onCleanup, Show } from "solid-js"

import { ANSWERS, EMPTY, follow, type Question } from "./conversation.ts"
import { Keys, Lost, Notice, useCurrent } from "./parts.tsx"
import { QuestionView } from "./question.tsx"
import { entries, session as load } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { titleOf } from "./text.ts"

/** All of something long that a remote agent asks. OpenCode's own questions don't scroll. */
export function QuestionPage(props: { swarm: Swarm; id: string; question: string; local: string }) {
  const { swarm, id, question, local } = props
  const context = usePlugin()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => load(access, id)), 2)
  const [asked, setAsked] = createSignal<Question>()
  const [ready, setReady] = createSignal(false)
  const left = new AbortController()
  let talk = EMPTY
  void follow(
    (after, signal) => swarm.ask((access) => entries(access, id, after, signal)),
    swarm.link,
    left.signal,
    (change) => {
      if (left.signal.aborted) return
      talk = change(talk)
      setAsked(talk.items.find((item): item is Question => item.kind === "question" && item.id === question))
      setReady(talk.ready)
    },
  )
  const back = once(() => void swarm.stopReading(local, question))
  // Someone may answer it elsewhere, such as on a phone.
  createEffect(() => {
    if (asked()?.settled) back()
  })
  swarm.setShown(id)
  onCleanup(() => {
    left.abort()
    swarm.setShown("")
  })
  context.keymap.layer(() => ({
    enabled: () => !asked(),
    commands: [{ bind: "escape", title: "Back", run: back }],
  }))
  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <text fg={context.theme.text.muted} wrapMode="none" truncate height={1} flexShrink={0}>
        {current.value ? `${titleOf(current.value)} on ${current.value.machineName}` : "Remote session"}
      </text>
      <Show when={current.problem} fallback={<Lost swarm={swarm} />}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <Show
        when={asked()}
        fallback={
          <box flexDirection="column" gap={1}>
            <text fg={context.theme.text.muted}>{ready() ? ANSWERS.none : "Loading"}</text>
            <Keys keys={[["esc", "conversation"]]} />
          </box>
        }
      >
        {(asked) => (
          <QuestionView
            question={asked()}
            session={current.value}
            send={async (answer, reason) => {
              await swarm.answer(id, asked(), answer, reason)
              await refresh()
            }}
            allowAll={async () => {
              if (await swarm.workWithoutAsking(id, true)) await refresh()
            }}
            unsure={swarm.unsure().has(`${id}/${question}`)}
            back={back}
          />
        )}
      </Show>
    </box>
  )
}

function once(run: () => void) {
  let done = false
  return () => {
    if (!done) run()
    done = true
  }
}
