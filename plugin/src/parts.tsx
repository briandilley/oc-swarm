// What our pages are made of.

import type { TextareaRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { setTimeout as sleep } from "node:timers/promises"
import { createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import { Problem, type Session } from "./server.ts"

export type Tone = "muted" | "info" | "success" | "warning" | "error"

export function useTone() {
  const context = usePlugin()
  return (tone: Tone) => (tone === "muted" ? context.theme.text.muted : context.theme.text.feedback[tone].base)
}

/** The same words as in the server's web pages. */
export function stateOf(session: Session): { label: string; tone: Tone } {
  if (session.endedBecause) return { label: "Ended", tone: "muted" }
  if (session.state === "notCloned") return { label: "Not cloned", tone: "error" }
  if (session.problem) return { label: "Waiting", tone: "warning" }
  if (session.stopping) return { label: "Stopping", tone: "muted" }
  switch (session.state) {
    case "starting":
      return { label: "Starting", tone: "info" }
    case "cloning":
      return { label: "Cloning", tone: "info" }
    case "working":
      return { label: "Working", tone: "info" }
    case "asking":
      return { label: "Needs your answer", tone: "warning" }
    default:
      return { label: "Ready", tone: "success" }
  }
}

export const titleOf = (session: Session) => session.title.replace(/\s+/g, " ").trim() || "New session"

export const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error))

/** Says what went wrong, and whether it may pass. */
const explained = (error: unknown) =>
  error instanceof Problem && error.passes ? `${error.message} Trying again.` : reasonOf(error)

/** Loads something and keeps it current while it is shown. */
export function useCurrent<T>(load: () => Promise<T>, seconds: number, first?: T) {
  const [current, setCurrent] = createStore<{ value?: T; problem?: string }>({ value: first })
  const left = new AbortController()
  onCleanup(() => left.abort())
  const refresh = async () => {
    try {
      const value = await load()
      // Changes only what is different, so the rest of the screen stays as it is.
      if (!left.signal.aborted) setCurrent(reconcile({ value }))
    } catch (error) {
      if (!left.signal.aborted) setCurrent("problem", explained(error))
    }
  }
  const keep = async () => {
    while (!left.signal.aborted) {
      await refresh()
      await sleep(seconds * 1000, undefined, { signal: left.signal }).catch(() => {})
    }
  }
  void keep()
  return { current, refresh }
}

/** Which keys do what. */
export function Keys(props: { keys: [key: string, what: string][] }) {
  const context = usePlugin()
  return (
    <box flexDirection="row" flexWrap="wrap" columnGap={2} flexShrink={0}>
      <For each={props.keys}>
        {([key, what]) => (
          <text fg={context.theme.text.muted}>
            <span style={{ fg: context.theme.text.base }}>{key}</span> {what}
          </text>
        )}
      </For>
    </box>
  )
}

/** Something to notice, next to a line in the color of what it means. */
export function Notice(props: { tone: Tone; children: JSX.Element }) {
  const tone = useTone()
  return (
    <box border={["left"]} borderColor={tone(props.tone)} paddingLeft={1} flexDirection="column" flexShrink={0}>
      {props.children}
    </box>
  )
}

/** Where the person types a prompt. It only goes to the remote agent, and what they typed
 * stays until it was sent. */
export function Composer(props: {
  placeholder: string
  sending: string
  /** What they typed before. */
  text: string
  keep: (text: string) => void
  send: (text: string) => Promise<void>
}) {
  const context = usePlugin()
  const tone = useTone()
  const [sending, setSending] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  let input: TextareaRenderable | undefined
  const send = async () => {
    const text = input?.plainText ?? ""
    if (!text.trim() || sending()) return
    setSending(true)
    setProblem()
    try {
      await props.send(text)
      props.keep("")
      if (input && !input.isDestroyed && input.plainText === text) input.clear()
    } catch (error) {
      setProblem(reasonOf(error))
    } finally {
      setSending(false)
    }
  }
  // Not at once, because Enter may still be on its way from the command that led here.
  onMount(() => setTimeout(() => input && !input.isDestroyed && input.focus(), 1))
  return (
    <box flexDirection="column" flexShrink={0}>
      <Show when={problem()}>{(problem) => <text fg={tone("error")}>{problem()}</text>}</Show>
      <box
        border={["left"]}
        borderColor={context.theme.text.feedback.info.base}
        backgroundColor={context.theme.background.raised.base}
        paddingX={1}
        paddingY={1}
      >
        <textarea
          ref={(it) => (input = it)}
          initialValue={props.text}
          placeholder={sending() ? props.sending : props.placeholder}
          placeholderColor={context.theme.text.muted}
          textColor={context.theme.text.base}
          focusedTextColor={context.theme.text.base}
          cursorColor={context.theme.text.base}
          minHeight={1}
          maxHeight={8}
          keyBindings={[
            { name: "return", action: "submit" },
            { name: "return", shift: true, action: "newline" },
            { name: "return", ctrl: true, action: "newline" },
            { name: "return", meta: true, action: "newline" },
            { name: "j", ctrl: true, action: "newline" },
          ]}
          onContentChange={() => input && props.keep(input.plainText)}
          onSubmit={send}
        />
      </box>
    </box>
  )
}
