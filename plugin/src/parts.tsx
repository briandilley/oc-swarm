// What our pages are made of.

import type { BoxRenderable, MouseEvent, PasteEvent, ScrollBoxRenderable, TextareaRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import type { Files } from "./files.ts"
import { type Link, Pace } from "./link.ts"
import { Problem, type Session } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { inLine, size } from "./text.ts"

/** How long to wait at most while the server doesn't answer, in milliseconds. */
const LONGEST_WAIT = 20_000

export type Tone = "muted" | "info" | "success" | "warning" | "error"

export function useTone() {
  const context = usePlugin()
  return (tone: Tone) => (tone === "muted" ? context.theme.text.muted : context.theme.text.feedback[tone].base)
}

/** The same words as in the server's web pages. */
export function stateOf(session: Session): { label: string; tone: Tone } {
  if (session.endedBecause) return { label: "Ended", tone: "muted" }
  if (session.offline) return { label: "Offline", tone: "muted" }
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
    case "idle":
      return { label: "Ready", tone: "success" }
    default:
      // From a newer server.
      return { label: "Unknown", tone: "muted" }
  }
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
  /** The files that go with it, if it can have any. */
  files?: Files
  keep: (text: string) => void
  send: (text: string) => Promise<void>
  /** One from an earlier visit that is still on its way. */
  before?: { text: string; done: Promise<void> } | undefined
  /** Whether the connection was lost while sending, so that nobody knows yet if it arrived. */
  unsure?: boolean
  /** Hands out a way to go on typing, because several dialogs in a row lose the place. Returns
   * what to do once this is gone. */
  ready?: (focus: () => void) => () => void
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
    if (sending()) return
    if (!text.trim() && !props.optional) {
      if (props.files?.all().length) setProblem("Also write what the agent should do with the files.")
      return
    }
    void wait(text, props.send(text))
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
  onMount(() => {
    focus()
    if (props.ready) onCleanup(props.ready(focus))
    if (props.before) void wait(props.before.text, props.before.done)
  })

  /** Has files take the place of their paths, which the field shows until then. */
  const paste = ({ bytes }: PasteEvent) => {
    const { files } = props
    if (!files || !input) return
    // Many terminals paste nothing if the clipboard only has a picture.
    if (!bytes.length) return addPicture(true)
    const field = input
    const [text, cursor] = [field.plainText, field.cursorOffset]
    queueMicrotask(async () => {
      const pasted = field.plainText
      const isCurrent = () => !field.isDestroyed && field.plainText === pasted
      try {
        if (!(await files.paste(new TextDecoder().decode(bytes), { isCurrent, focus }))) return
        setProblem()
        field.replaceText(text)
        field.cursorOffset = cursor
      } catch (error) {
        setProblem(reasonOf(error))
      }
    })
  }
  const addPicture = (quiet = false) => {
    setProblem()
    void props.files
      ?.picture()
      .then((reason) => void (reason && !quiet && setProblem(reason)))
      .catch((error) => setProblem(reasonOf(error)))
  }
  const takeBack = () => {
    const { files } = props
    if (files?.sending()) return files.stop()
    // They go with the prompt that is on its way.
    if (!files || sending()) return
    setProblem()
    const pasted = files.takeBack()
    if (pasted && input) input.insertText(pasted)
  }
  const addFile = () => void props.files?.ask().catch((error) => setProblem(reasonOf(error))).finally(focus)
  context.keymap.layer(() => ({
    enabled: () => props.files !== undefined,
    priority: 1,
    commands: [
      { bind: "ctrl+l", title: "Add a file", run: addFile },
      { bind: "ctrl+v", title: "Add the picture from the clipboard", run: () => addPicture() },
      {
        bind: "ctrl+t",
        title: "Take back the file that was added last",
        enabled: (props.files?.all().length ?? 0) > 0,
        run: takeBack,
      },
    ],
  }))
  // The same by name. Only commands of this mode can be found, and keys would work in dialogs too.
  context.keymap.layer(() => ({
    mode: "global",
    enabled: () => props.files !== undefined,
    commands: [
      {
        id: "oc-swarm.add-file",
        bind: false,
        title: "Add a file to the prompt",
        description: "Have the remote agent read a file from this computer",
        group: "Swarm",
        palette: true,
        run: addFile,
      },
      {
        id: "oc-swarm.add-picture",
        bind: false,
        title: "Add the picture from the clipboard to the prompt",
        description: "Such as a screenshot that you copied",
        group: "Swarm",
        palette: true,
        run: () => addPicture(),
      },
    ],
  }))
  return (
    <box flexDirection="column" flexShrink={0}>
      <Show when={problem()}>{(problem) => <text fg={tone("error")}>{problem()}</text>}</Show>
      <Show when={props.unsure}>
        <text fg={tone("warning")}>The connection was lost while this was sent. Finding out whether it arrived…</text>
      </Show>
      <box
        border={["left"]}
        borderColor={context.theme.text.feedback.info.base}
        backgroundColor={context.theme.background.raised.base}
        paddingX={1}
        paddingY={1}
        flexDirection="column"
      >
        <Show when={props.files?.all().length ? props.files : undefined}>
          {(files) => <FileList files={files()} busy={sending()} />}
        </Show>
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
          onPaste={paste}
        />
      </box>
    </box>
  )
}

/** The files that go with a prompt, and how the last ones got there. */
function FileList(props: { files: Files; busy: boolean }) {
  const context = usePlugin()
  const tone = useTone()
  const last = () => props.files.all().at(-1)
  const several = () => props.files.all().filter(({ together }) => together === last()?.together).length > 1
  const says = () => {
    if (props.files.sending()) return "Sending the files. Press ctrl+t to stop."
    if (props.busy) return "Sending…"
    if (last()?.pasted === undefined) return `Press ctrl+t to remove ${several() ? "the last ones" : "the last one"}.`
    return several()
      ? "The paths that you pasted became files. Press ctrl+t to turn them back into text."
      : "The path that you pasted became a file. Press ctrl+t to turn it back into text."
  }
  return (
    <box flexDirection="column" flexShrink={0} marginBottom={1}>
      <text fg={context.theme.text.muted}>
        {props.files.all().length > 1 ? "These files go with your prompt:" : "This file goes with your prompt:"}
      </text>
      <For each={props.files.all()}>
        {({ name, contents }) => (
          <text fg={context.theme.text.base} wrapMode="char">
            + {inLine(name)} <span style={{ fg: context.theme.text.muted }}>{size(contents.length)}</span>
          </text>
        )}
      </For>
      <text fg={tone("info")}>{says()}</text>
    </box>
  )
}
