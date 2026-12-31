import type { ScrollBoxRenderable } from "@opentui/core"
import type { PanelInput } from "@opencode/plugin/tui/context"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, Show } from "solid-js"

import { titleWithBot } from "./bots.ts"
import { Keys, Lost, Notice, useCurrent, useTone } from "./parts.tsx"
import type { Session } from "./server.ts"
import { stateOf } from "./state.ts"
import type { Swarm } from "./swarm.ts"

/** The person's remote sessions and those of their bots, on a page of its own or next to a local session. */
export function Sessions(props: { swarm: Swarm; panel?: PanelInput }) {
  const { swarm } = props
  const context = usePlugin()
  const tone = useTone()
  const { current } = useCurrent(swarm.link, swarm.every, 5, swarm.known)
  const [chosen, setChosen] = createSignal(swarm.latest)
  let list: ScrollBoxRenderable | undefined

  const own = () => current.value?.own ?? []
  const all = (): Session[] => [...own(), ...(current.value?.ofBots.sessions ?? [])]
  const mayNotUse = () => current.value?.ofBots.hasBots && !current.value.ofBots.mayUse
  const index = () => Math.max(0, all().findIndex(({ id }) => id === chosen()))
  const move = (by: number) => {
    const next = all()[Math.min(Math.max(index() + by, 0), all().length - 1)]
    if (!next) return
    setChosen(next.id)
    list?.scrollChildIntoView(next.id)
  }
  const open = () => {
    const session = all()[index()]
    if (!session) return
    swarm.latest = session.id
    context.ui.panel.close()
    void swarm.openRemote(session)
  }
  context.keymap.layer(() => ({
    commands: [
      { bind: "up", title: "Previous remote session", run: () => move(-1) },
      { bind: "down", title: "Next remote session", run: () => move(1) },
      { bind: "return", title: "Open the remote session", run: open },
      { bind: "n", title: "Start a remote session", run: () => void swarm.open() },
      { bind: "escape", title: "Back to local work", run: swarm.leave },
    ],
  }))

  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <text fg={context.theme.text.base} flexShrink={0}>
        <b>Remote sessions</b>
      </text>
      <Show when={current.problem} fallback={<Lost swarm={swarm} />}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <Show
        when={all().length}
        fallback={
          <box flexGrow={1}>
            <text fg={context.theme.text.muted}>
              No remote sessions yet. Press n to have an agent work on one of your machines.
            </text>
          </box>
        }
      >
        <scrollbox ref={(it) => (list = it)} flexGrow={1} focusable={false}>
          <For each={all()}>
            {(session, at) => (
              <>
                <Show when={at() === own().length}>
                  <text fg={context.theme.text.muted} paddingLeft={1} paddingTop={at() ? 1 : 0}>
                    Sessions of your bots
                  </text>
                </Show>
                <box
                  id={session.id}
                  flexDirection="column"
                  paddingX={1}
                  backgroundColor={at() === index() ? context.theme.background.raised.high : undefined}
                  onMouseUp={() => {
                    setChosen(session.id)
                    open()
                  }}
                >
                  <text fg={context.theme.text.base} wrapMode="none" truncate height={1}>
                    {titleWithBot(session)}
                  </text>
                  <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
                    <span style={{ fg: tone(stateOf(session).tone) }}>● {stateOf(session).label}</span> · {session.machineName}
                    {session.withoutAsking && !session.endedBecause && !session.bot ? " · without asking" : ""}
                  </text>
                </box>
              </>
            )}
          </For>
        </scrollbox>
      </Show>
      <Show when={mayNotUse()}>
        <text fg={context.theme.text.muted}>To see the sessions of your bots here too, run /swarm and approve this device again.</text>
      </Show>
      <Keys
        keys={[
          ["enter", "open"],
          ["n", "new"],
          ["esc", props.panel ? "close" : "local work"],
        ]}
      />
    </box>
  )
}
