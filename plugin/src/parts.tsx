// What our pages are made of.

import type { BoxRenderable, MouseEvent, ScrollBoxRenderable, TextareaRenderable } from "@opentui/core"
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
  if (session.stoppedBecause && session.state === "idle") return { label: "Stopped", tone: "muted" }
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

/** Runs something when the person clicks. Letting go here after selecting text elsewhere isn't
 * a click, and neither is letting go somewhere else. */
export function useClick(run: () => void) {
  let pressed = false
  return {
    onMouseDown: () => void (pressed = true),
    onMouseOut: () => void (pressed = false),
    onMouseUp(this: BoxRenderable, { x, y }: MouseEvent) {
      const inside = x >= this.x && x < this.x + this.width && y >= this.y && y < this.y + this.height
      if (pressed && inside) run()
      pressed = false
    },
  }
}

/** Something to read to its end. It starts at the top, and always says when there is more
 * below, because someone may decide about it. */
export function Readable(props: {
  /** Shows the part after or before this one, or the last or first. Says whether there is one. */
  turn?: (direction: 1 | -1, all: boolean) => boolean
  /** Whether another part follows. */
  more?: boolean
  /** Runs once the end was on the screen. */
  seen?: () => void
  children: JSX.Element
}) {
  const context = usePlugin()
  const [below, setBelow] = createSignal(0)
  let view: ScrollBoxRenderable | undefined
  const rest = () => (view ? Math.max(0, view.scrollHeight - view.viewport.height - view.scrollTop) : 0)
  const look = () =>
    view?.afterLayout(() => {
      setBelow(rest())
      if (view!.viewport.height > 0 && view!.scrollHeight > 0 && !rest() && !props.more) props.seen?.()
    })
  const scroll = (direction: 1 | -1, unit: "absolute" | "viewport", amount: number) => {
    if (!view) return
    const atEnd = direction > 0 ? rest() === 0 : view.scrollTop === 0
    if (!atEnd) view.scrollBy(direction * amount, unit)
    // Going back continues where the part before ended.
    else if (props.turn?.(direction, false)) view.scrollTo(direction > 0 ? 0 : Infinity)
    look()
  }
  const jump = (direction: 1 | -1) => {
    props.turn?.(direction, true)
    view?.scrollTo(direction > 0 ? Infinity : 0)
    look()
  }
  context.keymap.layer(() => ({
    commands: [
      { bind: "up", title: "Up", run: () => scroll(-1, "absolute", 1) },
      { bind: "down", title: "Down", run: () => scroll(1, "absolute", 1) },
      { bind: "pageup", title: "Page up", run: () => scroll(-1, "viewport", 0.9) },
      { bind: "pagedown", title: "Page down", run: () => scroll(1, "viewport", 0.9) },
      { bind: "home", title: "Start", run: () => jump(-1) },
      { bind: "end", title: "End", run: () => jump(1) },
    ],
  }))
  const rests = () => {
    if (below()) return `↓ ${below().toLocaleString()} more ${below() === 1 ? "line" : "lines"} below`
    return props.more ? "↓ Scroll on to see the next lines" : ""
  }
  return (
    <box flexDirection="column" flexGrow={1} flexShrink={1} minHeight={3}>
      <scrollbox
        ref={(it) => (view = it)}
        flexGrow={1}
        focusable={false}
        onSizeChange={look}
        verticalScrollbarOptions={{ onChange: look }}
        contentOptions={{ flexDirection: "column", onSizeChange: look }}
      >
        {props.children}
      </scrollbox>
      <text fg={rests() ? context.theme.text.feedback.warning.base : context.theme.text.muted} height={1} flexShrink={0}>
        {rests() || "This is the end"}
      </text>
    </box>
  )
}

/** Where the person types a prompt. It only goes to the remote agent, and what they typed
 * stays until it was sent. */
export function Composer(props: {
  placeholder: string
  sending: string
  /** Whether nothing is an answer too. */
  optional?: boolean
  /** What they typed before. */
  text: string
  keep: (text: string) => void
  send: (text: string) => Promise<void>
  /** Hands out a way to go on typing, because several dialogs in a row lose the place. */
  ready?: (focus: () => void) => void
}) {
  const context = usePlugin()
  const tone = useTone()
  const [sending, setSending] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  let input: TextareaRenderable | undefined
  const send = async () => {
    const text = input?.plainText ?? ""
    if ((!text.trim() && !props.optional) || sending()) return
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
  const focus = () => void setTimeout(() => input && !input.isDestroyed && input.focus(), 1)
  onMount(() => {
    focus()
    props.ready?.(focus)
  })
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
