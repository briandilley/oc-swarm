import type { ScrollBoxRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createSignal, For, on, onCleanup, Show, untrack } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import { ANSWERS, type Conversation, EMPTY, follow, newest, type Question, wanted } from "./conversation.ts"
import { ItemView, Prompt, useReplyStyle } from "./items.tsx"
import { Composer, Keys, Notice, reasonOf, stateOf, useCurrent, useTone } from "./parts.tsx"
import { QuestionView } from "./question.tsx"
import { entries, prompt, session as load, stop } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { titleOf } from "./text.ts"

/** Long sessions would slow OpenCode down, and local work with it. */
const MOST_SHOWN = 300
/** Of something the agent asks, next to the conversation. All of it shows before answering. */
const FEW_LINES = 5
const FEW_LETTERS = 400

/** Where the person types the first prompt of a session. */
export function NewSessionPage(props: { swarm: Swarm }) {
  const { swarm } = props
  const context = usePlugin()
  const { draft } = swarm
  context.keymap.layer(() => ({
    commands: [{ bind: "escape", title: "Back to local work", run: swarm.leave }],
  }))
  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <text fg={context.theme.text.base} flexShrink={0}>
        <b>New remote session</b>
      </text>
      <Show when={draft} fallback={<text fg={context.theme.text.muted}>Run /swarm-new to start one.</text>}>
        {(draft) => (
          <>
            <box flexGrow={1} flexDirection="column">
              <text fg={context.theme.text.muted}>
                Machine <span style={{ fg: context.theme.text.base }}>{draft().machine.name}</span>
              </text>
              <text fg={context.theme.text.muted}>
                AI connection <span style={{ fg: context.theme.text.base }}>{draft().connection.name}</span>
              </text>
              <text fg={context.theme.text.muted}>
                Model <span style={{ fg: context.theme.text.base }}>{draft().model}</span>
              </text>
              <text fg={context.theme.text.muted} marginTop={1}>
                The agent gets a new, empty sandbox on that machine. It can't see your local files.
              </text>
            </box>
            <Composer
              placeholder="What should the agent do?"
              sending="Starting…"
              text={swarm.unsent.get("") ?? ""}
              keep={(text) => swarm.unsent.set("", text)}
              send={(text) => swarm.begin(draft(), text)}
            />
          </>
        )}
      </Show>
      <Keys
        keys={[
          ["enter", "start"],
          ["shift+enter", "new line"],
          ["esc", "local work"],
        ]}
      />
    </box>
  )
}

/** A conversation with a remote agent. Can start with something that it asks. */
export function SessionPage(props: { swarm: Swarm; id: string; question: string; time: string | undefined }) {
  const { swarm, id } = props
  const context = usePlugin()
  const tone = useTone()
  const style = useReplyStyle()
  const { current, refresh } = useCurrent(() => swarm.ask((access) => load(access, id)), 2)
  const [talk, setTalk] = createStore<Conversation & { cut?: boolean }>({ ...EMPTY, items: [] })
  /** The question to answer. Its view stays when someone else does, so that no key ends up in
   * the conversation. */
  const [answering, setAnswering] = createSignal("")
  let view: ScrollBoxRenderable | undefined

  const left = new AbortController()
  onCleanup(() => left.abort())
  let whole = EMPTY
  let cut = false
  void follow(
    (after, signal) => swarm.ask((access) => entries(access, id, after, signal)),
    left.signal,
    (change) => {
      if (left.signal.aborted) return
      whole = change(whole)
      const recent = newest(whole, MOST_SHOWN, untrack(answering))
      cut ||= recent.items.length < whole.items.length
      whole = recent
      setTalk(reconcile({ ...whole, cut }))
    },
  )

  const waiting = () => (current.value?.waiting ?? []).filter(({ id }) => !talk.items.some((item) => item.id === id))
  const questions = () => talk.items.filter((item): item is Question => item.kind === "question" && !item.settled)
  // What the server knows about the session changed along with this.
  createEffect(on([() => talk.working, () => questions().length, () => talk.ready], () => void refresh(), { defer: true }))
  // Answered elsewhere, so the notice about them goes too.
  createEffect(
    on([() => talk.ready, () => questions().length], ([ready]) => {
      const open = new Set(questions().map((question) => question.id))
      if (ready) swarm.settled(id, (question) => !open.has(question))
    }),
  )
  // Helpers may work longer than the agent itself.
  const busy = () => (talk.working || current.value?.state === "working") && !current.value?.endedBecause
  const canStop = () =>
    !current.value?.endedBecause && (busy() || waiting().length > 0 || questions().length > 0 || current.value?.stopping)
  const end = async () => {
    try {
      await swarm.ask((access) => stop(access, id))
    } catch (error) {
      context.ui.toast.show({ title: "The agent wasn't stopped", message: reasonOf(error), variant: "error" })
    }
    await refresh()
  }

  createEffect(on([() => props.question, () => props.time], ([question]) => setAnswering(question)))
  const isAnswered = ({ id }: Question) => current.value?.answered.some((one) => one.id === id) ?? false
  const answerFirst = () => {
    const question = questions().find((one) => !isAnswered(one)) ?? questions()[0]
    if (question) setAnswering(question.id)
  }
  /** Another one that waits here, after the one on the screen. */
  const next = () => {
    const all = questions()
    const at = all.findIndex(({ id }) => id === answering())
    const other = [...all.slice(at + 1), ...all.slice(0, Math.max(at, 0))].find((one) => !isAnswered(one))
    return other && (() => void setAnswering(other.id))
  }
  const asked = () => talk.items.find((item): item is Question => item.kind === "question" && item.id === answering())
  createEffect(() => swarm.setShown(id))
  onCleanup(() => swarm.setShown(""))

  context.keymap.layer(() => ({
    enabled: () => !answering(),
    // Before the command that looks for questions in every session.
    priority: 1,
    commands: [
      { bind: "ctrl+y", title: "Answer the agent", enabled: questions().length > 0, run: answerFirst },
      { bind: "ctrl+s", title: "Stop the agent", enabled: canStop() ?? false, run: () => void end() },
      { bind: "ctrl+g", title: "Show changes", run: () => swarm.openChanges(id) },
      { bind: "escape", title: "Back to local work", run: swarm.leave },
      { bind: "tab", title: "Remote sessions", run: () => void swarm.open() },
      { bind: "pageup", title: "Scroll up", run: () => view?.scrollBy(-0.5, "viewport") },
      { bind: "pagedown", title: "Scroll down", run: () => view?.scrollBy(0.5, "viewport") },
    ],
  }))

  context.keymap.layer(() => ({
    enabled: () => Boolean(answering()) && !asked(),
    commands: [{ bind: "escape", title: "Back", run: () => void setAnswering("") }],
  }))
  const unanswered = (question: Question) => {
    if (current.value?.stopping || current.value?.endedBecause) return "Nobody can answer this any more."
    if (isAnswered(question)) return "Sending your answer…"
    return "Press ctrl+y to see all of it and answer."
  }
  const answers = () => (
    <Show
      when={asked()?.id}
      keyed
      fallback={
        <box flexDirection="column" gap={1}>
          <text fg={context.theme.text.muted}>{talk.ready ? ANSWERS.none : "Loading"}</text>
          <Keys keys={[["esc", "conversation"]]} />
        </box>
      }
    >
      {(question: string) => (
        <QuestionView
          question={asked()!}
          session={current.value}
          send={async (answer, reason) => {
            await swarm.answer(id, question, answer, reason)
            await refresh()
          }}
          next={next()}
          back={() => setAnswering("")}
        />
      )}
    </Show>
  )

  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <box flexDirection="column" flexShrink={0}>
        <text fg={context.theme.text.base} wrapMode="none" truncate height={1}>
          <b>{current.value ? titleOf(current.value) : "Remote session"}</b>
        </text>
        <Show when={current.value} fallback={<text fg={context.theme.text.muted}>Loading</text>}>
          {(session) => (
            <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
              <span style={{ fg: tone(stateOf(session()).tone) }}>● {stateOf(session()).label}</span> · Remote on{" "}
              {session().machineName} · {session().model}
            </text>
          )}
        </Show>
      </box>
      <Show when={!answering()} fallback={answers()}>
        <scrollbox
          ref={(it) => (view = it)}
          flexGrow={1}
          focusable={false}
          stickyScroll
          stickyStart="bottom"
          contentOptions={{ flexDirection: "column", gap: 1 }}
        >
          <Show when={talk.cut}>
            <text fg={context.theme.text.muted}>Earlier parts are in the server's web pages.</text>
          </Show>
          <For each={talk.items}>{(item) => <ItemView item={item} style={style} />}</For>
          <For each={waiting()}>{(one) => <Prompt text={one.text} note="Not delivered yet" />}</For>
          <For each={questions()}>
            {(question) => (
              <Notice tone="warning">
                <text fg={context.theme.text.base}>{wanted(question).title}</text>
                <text fg={context.theme.text.base} wrapMode="char">
                  {beginning(wanted(question).command ?? wanted(question).inputs.map((input) => input.join(": ")).join("\n"))}
                </text>
                <text fg={context.theme.text.muted}>{unanswered(question)}</text>
              </Notice>
            )}
          </For>
          <Show
            when={current.value?.problem}
            fallback={
              <Show when={(busy() || waiting().length > 0) && questions().length === 0}>
                <text fg={context.theme.text.muted}>
                  {busy() ? "Working…" : "Getting the agent and its sandbox ready…"}
                </text>
              </Show>
            }
          >
            {(problem) => (
              <Notice tone="warning">
                <text fg={context.theme.text.base}>{problem()}</text>
              </Notice>
            )}
          </Show>
        </scrollbox>
        <Show when={!talk.connected || current.problem}>
          <Notice tone="warning">
            <text fg={context.theme.text.base}>
              {current.problem ?? "The connection to the server was lost. Trying again. The agent keeps working."}
            </text>
          </Notice>
        </Show>
        <Show
          when={!current.value?.endedBecause}
          fallback={
            <Notice tone="muted">
              <text fg={context.theme.text.base}>{current.value?.endedBecause}</text>
            </Notice>
          }
        >
          <Composer
            placeholder={busy() ? "Correct the agent while it works" : "Ask for something else"}
            sending="Sending…"
            text={swarm.unsent.get(id) ?? ""}
            keep={(text) => swarm.unsent.set(id, text)}
            send={async (text) => {
              await swarm.ask((access) => prompt(access, id, text))
              await refresh()
            }}
          />
        </Show>
        <Keys
          keys={[
            ...(questions().length ? [["ctrl+y", "answer"] as [string, string]] : []),
            ["enter", "send"],
            ...(canStop() ? [["ctrl+s", "stop"] as [string, string]] : []),
            ["ctrl+g", "changes"],
            ["tab", "remote sessions"],
            ["esc", "local work"],
          ]}
        />
      </Show>
    </box>
  )
}

/** Enough of a text to know what it is about. */
function beginning(text: string) {
  const lines = text.split("\n").slice(0, FEW_LINES).join("\n").slice(0, FEW_LETTERS)
  return lines.length < text.length ? `${lines}…` : text
}
