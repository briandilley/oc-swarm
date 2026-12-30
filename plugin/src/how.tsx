// Dialogs about how agents work. OpenCode's own ones don't do for this: its list cuts off what a choice means, and
// leaves out one that nobody can choose. Its question says yes on Enter, and newer versions answer Esc like the other
// choice.

import type { ScrollBoxRenderable } from "@opentui/core"
import { useTerminalDimensions } from "@opentui/solid"
import type { Context } from "@opencode/plugin/tui/context"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, type JSX, Show } from "solid-js"

import { Keys, useClick } from "./parts.tsx"
import { aboutPart, KEEP_ASKING, type Warning, WITHOUT_ASKING } from "./without-asking.ts"

/** What the rest of the dialog with a long text needs, in lines. */
const AROUND = 9

export type HowChoice<T> = {
  value: T
  title: string
  /** What it means, always all of it. */
  about: string
  /** Whether nobody can choose it. `about` says why. */
  isOff?: boolean
}

/** Has the person choose. What they have now is selected, so Enter alone changes nothing. */
export const askHow = <T,>(context: Context, title: string, current: T, choices: HowChoice<T>[]) =>
  opened<T | undefined>(context, undefined, (choose) => <Choices title={title} current={current} choices={choices} choose={choose} />)

/** Has the person read what it means that agents work without asking, and returns whether they want that. */
export const askToRead = (context: Context, title: string, unread: Warning[]) =>
  opened(context, false, (choose) => <Means title={title} unread={unread} choose={choose} />)

/** Shows a dialog until someone chooses something. Closing it in any other way returns `closed`. */
function opened<T>({ ui }: Context, closed: T, show: (choose: (chosen: T) => void) => JSX.Element): Promise<T> {
  return new Promise((resolve) => {
    const choose = (chosen: T) => {
      resolve(chosen)
      ui.dialog.clear()
    }
    ui.dialog.show(
      () => show(choose),
      () => resolve(closed),
    )
    ui.dialog.set({ size: "large" })
  })
}

function Frame(props: { title: string; children: JSX.Element }) {
  const context = usePlugin()
  return (
    <box flexDirection="column" paddingX={4} paddingBottom={1} gap={1}>
      <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
        <text fg={context.theme.text.base}>
          <b>{props.title}</b>
        </text>
        <box {...useClick(() => context.ui.dialog.clear())}>
          <text fg={context.theme.text.muted}>esc</text>
        </box>
      </box>
      {props.children}
    </box>
  )
}

function Choices<T>(props: { title: string; current: T; choices: HowChoice<T>[]; choose: (chosen: T) => void }) {
  const context = usePlugin()
  const [at, setAt] = createSignal(props.current)
  const possible = () => props.choices.filter(({ isOff }) => !isOff)
  const move = (by: number) => {
    const all = possible()
    const now = all.findIndex(({ value }) => value === at())
    setAt(() => all[(now + by + all.length) % all.length]!.value)
  }
  context.keymap.layer(() => ({
    mode: "global",
    priority: 100,
    commands: [
      { bind: "up", title: "Previous", run: () => move(-1) },
      { bind: "down", title: "Next", run: () => move(1) },
      { bind: "return", title: "Choose", run: () => props.choose(at()) },
    ],
  }))
  return (
    <Frame title={props.title}>
      <box flexDirection="column" flexShrink={0}>
        <For each={props.choices}>
          {(one) => {
            const isHere = () => one.value === at()
            return (
              <box
                flexDirection="column"
                paddingX={1}
                backgroundColor={isHere() ? context.theme.background.raised.high : undefined}
                {...useClick(() => !one.isOff && props.choose(one.value))}
              >
                <text fg={one.isOff ? context.theme.text.faint : context.theme.text.base} selectable={false}>
                  {isHere() ? "› " : "  "}
                  {one.title}
                  {one.value === props.current ? " (now)" : ""}
                </text>
                <text fg={context.theme.text.muted} wrapMode="word" paddingLeft={2} selectable={false}>
                  {one.about}
                </text>
              </box>
            )
          }}
        </For>
      </box>
      <Keys
        keys={[
          ["↑ ↓", "change"],
          ["enter", "choose"],
        ]}
      />
    </Frame>
  )
}

function Means(props: { title: string; unread: Warning[]; choose: (wanted: boolean) => void }) {
  const context = usePlugin()
  const size = useTerminalDimensions()
  const [wanted, setWanted] = createSignal(false)
  /** How much the whole text takes. A scroll box would take all that there is, and leave no place for the answers. */
  const [lines, setLines] = createSignal(1)
  // OpenCode leaves the first quarter of the screen free.
  const room = () => Math.max(3, Math.floor((size().height * 3) / 4) - AROUND)
  let view: ScrollBoxRenderable | undefined
  /** In a small terminal, all of it has to be on the screen before anyone can agree. */
  const choose = (wanted: boolean) => {
    if (wanted && view && view.scrollTop + view.viewport.height < view.scrollHeight) return view.scrollBy(1, "viewport")
    props.choose(wanted)
  }
  context.keymap.layer(() => ({
    mode: "global",
    priority: 100,
    commands: [
      { bind: "left", title: KEEP_ASKING, run: () => void setWanted(false) },
      { bind: "right", title: WITHOUT_ASKING, run: () => void setWanted(true) },
      { bind: "tab", title: "The other choice", run: () => void setWanted((now) => !now) },
      { bind: "up", title: "Up", run: () => view?.scrollBy(-1) },
      { bind: "down", title: "Down", run: () => view?.scrollBy(1) },
      { bind: "return", title: "Choose", run: () => choose(wanted()) },
    ],
  }))
  const Choice = (choice: { on: boolean; children: string }) => (
    <box
      paddingX={1}
      backgroundColor={wanted() === choice.on ? context.theme.background.raised.high : undefined}
      {...useClick(() => choose(choice.on))}
    >
      <text fg={wanted() === choice.on ? context.theme.text.base : context.theme.text.muted} selectable={false}>
        {wanted() === choice.on ? <b>› {choice.children}</b> : `  ${choice.children}`}
      </text>
    </box>
  )
  return (
    <Frame title={props.title}>
      <scrollbox
        ref={(it) => (view = it)}
        focusable={false}
        height={Math.min(lines(), room())}
        flexGrow={0}
        flexShrink={0}
        contentOptions={{ flexDirection: "column", onSizeChange: () => view?.afterLayout(() => setLines(view!.scrollHeight)) }}
      >
        <For each={props.unread}>
          {(one, at) => (
            <text fg={context.theme.text.base} wrapMode="word" flexShrink={0} marginTop={at() ? 1 : 0}>
              <Show when={aboutPart(one)}>{(about) => <b>{about()}: </b>}</Show>
              {one.text}
            </text>
          )}
        </For>
      </scrollbox>
      <box flexDirection="row" flexWrap="wrap" columnGap={1} flexShrink={0}>
        <Choice on={false}>{KEEP_ASKING}</Choice>
        <Choice on={true}>{WITHOUT_ASKING}</Choice>
      </box>
      <Keys
        keys={[
          ...(lines() > room() ? [["↑ ↓", "read all of it"] as [string, string]] : []),
          ["← →", "change"],
          ["enter", "choose"],
        ]}
      />
    </Frame>
  )
}
