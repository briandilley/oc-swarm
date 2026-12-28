import type { ScrollBoxRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js"

import { type ChangedFile, type Changes, inParts, instead, KINDS, leftOut, notShown, type Run } from "./changes.ts"
import { Keys, Notice, Readable, reasonOf, useClick, useTone } from "./parts.tsx"
import { changes } from "./server.ts"
import type { Tone } from "./state.ts"
import type { Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"

const TONES: Record<ChangedFile["kind"], Tone> = { new: "success", changed: "info", deleted: "error" }

/** What is different in the sandbox of a remote session since it started. */
export function ChangesPage(props: { swarm: Swarm; id: string; native: boolean }) {
  const { swarm, id } = props
  const context = usePlugin()
  const [found, setFound] = createSignal<Changes>()
  const [problem, setProblem] = createSignal<string>()
  const [comparing, setComparing] = createSignal(false)
  const [chosen, setChosen] = createSignal(0)
  const [reading, setReading] = createSignal(false)
  let left = false
  onCleanup(() => (left = true))

  // Only when asked, because the agent may change more at any time.
  const compare = async () => {
    if (comparing()) return
    setComparing(true)
    setProblem()
    setFound()
    setChosen(0)
    try {
      const now = await swarm.ask((access) => changes(access, id))
      if (!left) setFound(now)
    } catch (error) {
      if (!left) setProblem(reasonOf(error))
    } finally {
      setComparing(false)
    }
  }
  void compare()

  const files = () => found()?.files ?? []
  const file = () => files()[chosen()]
  let list: ScrollBoxRenderable | undefined
  const move = (by: number) => {
    setChosen(Math.max(0, Math.min(chosen() + by, files().length - 1)))
    list?.scrollChildIntoView(`file-${chosen()}`)
  }
  const back = () => (reading() ? void setReading(false) : props.native ? swarm.leave() : swarm.openSession(id))
  context.keymap.layer(() => ({
    commands: [
      { bind: "escape", title: "Back", run: back },
      { bind: "n", title: "Next file", enabled: reading(), run: () => move(1) },
      { bind: "p", title: "Previous file", enabled: reading(), run: () => move(-1) },
      { bind: "up", title: "Previous file", enabled: !reading(), run: () => move(-1) },
      { bind: "down", title: "Next file", enabled: !reading(), run: () => move(1) },
      { bind: "return", title: "Read the changes", enabled: !reading(), run: () => void setReading(files().length > 0) },
      { bind: "r", title: "Compare again", enabled: !reading(), run: () => void compare() },
    ],
  }))

  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <box flexDirection="column" flexShrink={0}>
        <text fg={context.theme.text.base}>
          <b>Changes in the sandbox</b>
        </text>
        <text fg={context.theme.text.muted}>Compared with the files when this session started.</text>
      </box>
      <Show when={problem()}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <Show when={comparing()}>
        <text fg={context.theme.text.muted}>Comparing…</text>
      </Show>
      <Show
        when={reading() && file()}
        keyed
        fallback={
          <scrollbox ref={(it) => (list = it)} flexGrow={1} focusable={false}>
            <Show when={found() && !files().length}>
              <text fg={context.theme.text.base}>Nothing changed.</text>
            </Show>
            <For each={files()}>
              {(file, at) => (
                <box
                  id={`file-${at()}`}
                  paddingX={1}
                  backgroundColor={at() === chosen() ? context.theme.background.raised.high : undefined}
                  {...useClick(() => {
                    setChosen(at())
                    setReading(true)
                  })}
                >
                  <About file={file} short />
                </box>
              )}
            </For>
            <Show when={found()?.more}>
              {(more) => (
                <text fg={context.theme.text.base} marginTop={1}>
                  {notShown(more(), "Open the sandbox in the server's web pages")}
                </text>
              )}
            </Show>
            <Show when={found()?.ignored}>
              {(ignored) => (
                <text fg={context.theme.text.muted} marginTop={1}>
                  {leftOut(ignored())}
                </text>
              )}
            </Show>
          </scrollbox>
        }
      >
        {(file: ChangedFile) => (
          <>
            <About file={file} />
            <Show when={file.patch} fallback={<text fg={context.theme.text.base} flexGrow={1}>{instead(file)}</text>}>
              {(patch) => <Patch patch={patch()} />}
            </Show>
          </>
        )}
      </Show>
      <Keys
        keys={
          reading()
            ? [
                ["↑ ↓ pgup pgdn", "read"],
                ["n", "next file"],
                ["p", "previous file"],
                ["esc", "all files"],
              ]
            : [
                ["enter", "read"],
                ["r", "refresh"],
                ["esc", "conversation"],
              ]
        }
      />
    </box>
  )
}

function About(props: { file: ChangedFile; short?: boolean }) {
  const context = usePlugin()
  const tone = useTone()
  return (
    <text
      fg={context.theme.text.base}
      flexShrink={0}
      {...(props.short ? { wrapMode: "none", truncate: true, height: 1 } : { wrapMode: "char" })}
    >
      <span style={{ fg: tone(TONES[props.file.kind]) }}>{KINDS[props.file.kind]}</span>
      {props.file.added > 0 && <span style={{ fg: tone("success") }}> +{props.file.added}</span>}
      {props.file.removed > 0 && <span style={{ fg: tone("error") }}> −{props.file.removed}</span>} {inLine(props.file.path)}
    </text>
  )
}

/** All of the lines, some at a time, because drawing them all would slow OpenCode down. */
function Patch(props: { patch: string }) {
  const context = usePlugin()
  const parts = createMemo(() => inParts(props.patch))
  const [at, setAt] = createSignal(0)
  const part = () => parts()[at()]!
  const turn = (direction: 1 | -1, all: boolean) => {
    const next = !all ? at() + direction : direction > 0 ? parts().length - 1 : 0
    if (next === at() || !parts()[next]) return false
    setAt(next)
    return true
  }
  const { text, background } = context.theme.diff
  const colors: Record<Run["sign"], { fg: typeof text.added; bg?: typeof text.added }> = {
    "+": { fg: text.added, bg: background.added },
    "-": { fg: text.removed, bg: background.removed },
    "@": { fg: text.hunkHeader },
    " ": { fg: text.context },
  }
  return (
    <>
      <Readable turn={turn} more={at() + 1 < parts().length}>
        <For each={part().runs}>
          {({ sign, text }) => (
            <box backgroundColor={colors[sign].bg} flexShrink={0}>
              <text fg={colors[sign].fg} wrapMode="char">
                {text}
              </text>
            </box>
          )}
        </For>
      </Readable>
      <Show when={parts().length > 1}>
        <text fg={context.theme.text.muted} height={1} flexShrink={0}>
          Lines {part().first.toLocaleString()} to {part().last.toLocaleString()} of {parts().at(-1)!.last.toLocaleString()}
        </text>
      </Show>
    </>
  )
}
