import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createMemo, createSignal, on, onCleanup, Show } from "solid-js"

import { type OfBot, whoReads } from "./bots.ts"
import { NOT_YET, YOU_STOPPED, YOUR_STOP } from "./native-session.ts"
import { canClone, isDisconnected, noteOf } from "./note.ts"
import { reasonOf, useCurrent } from "./parts.tsx"
import { clone, session } from "./server.ts"
import { HOW, type Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"

/** Every prompt gets ready for a moment. Only what takes longer says so, in milliseconds. */
const USUAL = 3_000
/** How often to look whether `/models` can help a session without an AI connection, in seconds. This asks AI services. */
const SELDOM = 60

/** Says above the prompt of a session on a machine what keeps its agent from going on and what helps, or what it waits
 * for. While nothing goes on, says that its sandbox is asleep, or which commands its agent left in the background. In one
 * of a bot, always says who reads along, before anyone writes there. */
export function Asleep(props: { swarm: Swarm }) {
  return (
    <Show when={props.swarm.native()?.remote} keyed>
      {(id: string) => <Sandbox swarm={props.swarm} id={id} local={props.swarm.native()!.local} bot={props.swarm.native()!.bot} />}
    </Show>
  )
}

function Sandbox({ swarm, id, local, bot }: { swarm: Swarm; id: string; local: string; bot: OfBot | undefined }) {
  const context = usePlugin()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => session(access, id)), 5)
  const works = createMemo(() => context.data.session.status(local) === "running")
  createEffect(on([works, swarm.howChanged], () => void refresh(), { defer: true }))

  // Once more of the answer is there, the agent may be past what this says it waits for.
  const said = createMemo(
    () => context.data.session.message.list(local).findLast((one) => one.type === "assistant")?.content.length,
  )
  const getsReady = () => ["cloning", "starting"].includes(current.value?.state ?? "")
  createEffect(on(said, () => getsReady() && void refresh(), { defer: true }))

  const [slow, setSlow] = createSignal(false)
  const isStarting = createMemo(() => current.value?.state === "starting")
  createEffect(() => {
    setSlow(false)
    if (!isStarting()) return
    const timer = setTimeout(() => void refresh().then(() => setSlow(true)), USUAL)
    onCleanup(() => clearTimeout(timer))
  })

  const needsConnection = createMemo(() => {
    const now = current.value
    return Boolean(now && !now.endedBecause && isDisconnected(now))
  })
  // Until this is known, and while the server is away, it's as usual.
  const [lists, setLists] = createSignal(true)
  createEffect(() => {
    if (!needsConnection()) return
    const look = () => void swarm.refreshModels(local).then(setLists, () => {})
    look()
    const timer = setInterval(look, SELDOM * 1_000)
    onCleanup(() => clearInterval(timer))
  })

  const cloneAgain = async () => {
    try {
      await swarm.ask((access) => clone(access, id))
    } catch (error) {
      context.ui.toast.show({ title: "The repository wasn't cloned", message: reasonOf(error), variant: "error" })
    }
    await refresh()
  }
  context.keymap.layer(() => ({
    mode: "global",
    commands: canClone(current.value)
      ? [
          {
            id: "oc-swarm.clone",
            title: "Clone the repository again",
            description: "Try again what this session needs before it starts",
            group: "Swarm",
            palette: true as const,
            slash: { name: "swarm-clone" },
            run: () => void cloneAgain(),
          },
        ]
      : [],
  }))

  /** How the last answer here ended. */
  const last = () => context.data.session.message.list(local).findLast((one) => one.type === "idle")
  /** Whether that was `/swarm-stop`, or a stop that arrived late. Both say so in the answer. */
  const isStopped = () => {
    const asked = context.data.session.message
      .list(local)
      .findLast(({ type }) => type === "user" || type === "synthetic")
    const { says } = (asked?.metadata?.swarm ?? {}) as { says?: string }
    return Boolean(says?.startsWith(YOU_STOPPED) || says?.startsWith(YOUR_STOP))
  }
  /** Whether the last thing that the session says is that a stop hasn't arrived. */
  const stops = () => {
    const part = context.data.session.message.list(local).findLast((one) => one.type === "assistant")?.content.at(-1)
    return part?.type === "text" && part.text === NOT_YET
  }
  const note = () =>
    noteOf(current.value, {
      works: works(),
      lost: swarm.lost(),
      stops: stops(),
      refused: current.problem,
      slow: slow(),
      told: last()?.error?.message ?? "",
      interrupted: last()?.outcome === "interrupted" || isStopped(),
      lists: lists(),
      server: swarm.server,
    })
  /** Whoever comes back to a session has to see this, because its agent never asks. */
  const how = () => {
    const now = current.value
    if (!now || now.endedBecause || bot) return
    const says = now.withoutAsking ? "Works without asking" : now.asksBecause && `Asks first. ${inLine(now.asksBecause)}`
    if (!says || !now.mayWorkWithoutAsking) return says
    // People can choose other keys.
    return `${says} · ${context.keymap.shortcuts(HOW.id)[0] ?? `/${HOW.slash}`} to change`
  }
  return (
    <Show when={note() || how() || bot}>
      <box flexDirection="column" paddingLeft={3} paddingRight={2} paddingBottom={1} flexShrink={0}>
        <Show when={note()}>
          {(note) => (
            <text fg={note().needed ? context.theme.text.base : context.theme.text.muted} wrapMode="word">
              {note().text.split("\n").map(inLine).join("\n")}
            </text>
          )}
        </Show>
        <Show when={bot}>
          {(bot) => (
            <text fg={context.theme.text.feedback.warning.base} wrapMode="word">
              {whoReads(bot())}
            </text>
          )}
        </Show>
        <Show when={how()}>
          {(how) => (
            <text fg={current.value?.withoutAsking ? context.theme.text.feedback.warning.base : context.theme.text.muted} wrapMode="word">
              {how()}
            </text>
          )}
        </Show>
      </box>
    </Show>
  )
}
