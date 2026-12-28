// What our pages are made of.

import type { BoxRenderable, MouseEvent, ScrollBoxRenderable, TextareaRenderable } from "@opentui/core"
import { useKeyboard } from "@opentui/solid"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import { type Link, Pace } from "./link.ts"
import { Problem } from "./server.ts"
import type { Tone } from "./state.ts"
import type { Swarm } from "./swarm.ts"

/** How long no key was pressed before one can decide something, in milliseconds. Someone who still
 * types hasn't read it, so their keys were for something else. */
const TOO_SOON = 500
/** How long to wait at most while the server doesn't answer, in milliseconds. */
const LONGEST_WAIT = 20_000

export function useTone() {
  const context = usePlugin()
  return (tone: Tone) => (tone === "muted" ? context.theme.text.muted : context.theme.text.feedback[tone].base)
}

export const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error))

/** Says what went wrong, and whether it may pass. */
const explained = (error: unknown) =>
  error instanceof Problem && error.passes ? `${error.message} Trying again.` : reasonOf(error)

/** Loads something and keeps it current while it is shown. If that fails for a while,
 * `Lost` says so. The problem here is one that won't pass, or that there is nothing yet. */
export function useCurrent<T>(link: Link, load: () => Promise<T>, seconds: number, first?: T) {
  const [current, setCurrent] = createStore<{ value?: T; problem?: string }>({ value: first })
  const left = new AbortController()
  onCleanup(() => left.abort())
  const refresh = async () => {
    try {
      const value = await load()
      // Changes only what is different, so the rest of the screen stays as it is.
      if (!left.signal.aborted) setCurrent(reconcile({ value }))
      return true
    } catch (error) {
      const passes = error instanceof Problem && error.passes
      if (!left.signal.aborted && !(passes && current.value)) setCurrent("problem", explained(error))
      return false
    }
  }
  const keep = async () => {
    const pace = new Pace(link, seconds * 1000, LONGEST_WAIT)
    while (!left.signal.aborted) await pace.rest(await refresh(), left.signal)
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

/** Says that what is on the screen may be old, and that this changes nothing for the agents. */
export function Lost(props: { swarm: Swarm; /** Whether the agent here does nothing. */ stopped?: boolean }) {
  const context = usePlugin()
  return (
    <Show when={props.swarm.lost()}>
      <Notice tone="warning">
        <text fg={context.theme.text.base}>The connection to the server was lost. Trying again.</text>
        <text fg={context.theme.text.muted}>
          {props.stopped ? "What is new" : "Agents keep working. What they did meanwhile"} appears here once it is back.
        </text>
      </Notice>
    </Show>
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

/** Whether keys that decide something count by now. `ours` are those. */
export function useQuiet(ours: RegExp, pause = () => false) {
  const [ready, setReady] = createSignal(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  const wait = () => {
    clearTimeout(timer)
    setReady(false)
    timer = setTimeout(() => setReady(true), TOO_SOON)
  }
  wait()
  useKeyboard(({ name, ctrl, meta }) => {
    if (pause()) return
    // Other letters mean that someone writes, and the next one may be one of ours.
    const writes = (name.length === 1 || name === "space") && !ctrl && !meta && !ours.test(name)
    if (!ready() || writes) wait()
  })
  onCleanup(() => clearTimeout(timer))
  return { ready, wait }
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

/** Where the person types something for a remote agent. It stays until it was sent. */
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
  const send = () => {
    const text = input?.plainText ?? ""
    // As in OpenCode's own prompt. An agent couldn't do anything with it.
    const command = context.keymap.commands().find(({ slash }) => slash?.name.startsWith("swarm") && text.trim() === `/${slash.name}`)
    if (command?.id) {
      input?.clear()
      return context.keymap.dispatch(command.id)
    }
    if (!sending()) void wait(text, props.send(text))
  }
  const wait = async (text: string, done: Promise<void>) => {
    setSending(true)
    setProblem()
    try {
      await done
      // They may have written something else meanwhile.
      if (props.text === text) props.keep("")
      if (input && !input.isDestroyed && input.plainText === text) input.clear()
    } catch (error) {
      setProblem(reasonOf(error))
    } finally {
      setSending(false)
    }
  }
  // Not at once, because Enter may still be on its way from the command that led here.
  const focus = () => void setTimeout(() => input && !input.isDestroyed && input.focus(), 1)
  onMount(focus)
  return (
    <box flexDirection="column" flexShrink={0}>
      <Show when={problem()}>{(problem) => <text fg={tone("error")}>{problem()}</text>}</Show>
      <box
        border={["left"]}
        borderColor={context.theme.text.feedback.info.base}
        backgroundColor={context.theme.background.raised.base}
        paddingX={1}
        paddingY={1}
        flexDirection="column"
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
