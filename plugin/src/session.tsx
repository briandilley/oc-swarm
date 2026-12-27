import type { ScrollBoxRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, For, on, onCleanup, Show } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import { type Conversation, EMPTY, follow, type Question } from "./conversation.ts"
import { ItemView, Prompt, useReplyStyle } from "./items.tsx"
import { Composer, Keys, Notice, stateOf, titleOf, useCurrent, useTone } from "./parts.tsx"
import { entries, prompt, session as load } from "./server.ts"
import type { Swarm } from "./swarm.ts"

/** Long sessions would slow OpenCode down, and local work with it. */
const MOST_SHOWN = 300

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

/** A conversation with a remote agent. */
export function SessionPage(props: { swarm: Swarm; id: string }) {
  const { swarm, id } = props
  const context = usePlugin()
  const tone = useTone()
  const style = useReplyStyle()
  const { current, refresh } = useCurrent(() => swarm.ask((access) => load(access, id)), 2)
  const [talk, setTalk] = createStore<Conversation & { cut?: boolean }>({ ...EMPTY, items: [] })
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
      if (whole.items.length > MOST_SHOWN) {
        whole = { ...whole, items: whole.items.slice(-MOST_SHOWN) }
        cut = true
      }
      setTalk(reconcile({ ...whole, cut }))
    },
  )

  const waiting = () => (current.value?.waiting ?? []).filter(({ id }) => !talk.items.some((item) => item.id === id))
  const questions = () => talk.items.filter((item): item is Question => item.kind === "question" && !item.settled)
  // What the server knows about the session changed along with this.
  createEffect(on([() => talk.working, () => questions().length, () => talk.ready], () => void refresh(), { defer: true }))
  // Helpers may work longer than the agent itself.
  const busy = () => (talk.working || current.value?.state === "working") && !current.value?.endedBecause

  context.keymap.layer(() => ({
    commands: [
      { bind: "escape", title: "Back to local work", run: swarm.leave },
      { bind: "tab", title: "Remote sessions", run: () => void swarm.open() },
      { bind: "pageup", title: "Scroll up", run: () => view?.scrollBy(-0.5, "viewport") },
      { bind: "pagedown", title: "Scroll down", run: () => view?.scrollBy(0.5, "viewport") },
    ],
  }))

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
              <text fg={context.theme.text.base}>
                {question.subagent ? "A helper of the agent asks" : "The agent asks"} before it does this:
              </text>
              <text fg={context.theme.text.base}>{String(question.input.command ?? question.name)}</text>
              <text fg={context.theme.text.muted}>Answer it in your browser: {swarm.server}/sessions/{id}</text>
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
          ["enter", "send"],
          ["tab", "remote sessions"],
          ["esc", "local work"],
        ]}
      />
    </box>
  )
}
