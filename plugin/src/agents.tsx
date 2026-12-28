import type { ScrollBoxRenderable } from "@opentui/core"
import type { PanelInput } from "@opencode/plugin/tui/context"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, onCleanup, Show } from "solid-js"

import { type Conversation, EMPTY, follow, newest, type Tool } from "./conversation.ts"
import { Keys, Lost, Notice, reasonOf, useClick, useCurrent, useTone } from "./parts.tsx"
import { askToEnd, nameOf, stateOfPlan, stateOfTask, summary, waits } from "./planned.ts"
import { entries, type Plan, plan as planWith, type PlanTask } from "./server.ts"
import type { Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"

/** How often to look, in seconds. The plugin's part next to the sessions knows the plan already. */
const OFTEN = 2

/** Says above the prompt how the agents of this chat's plan are doing. It takes no keys. */
export function Agents(props: { swarm: Swarm; chat: string }) {
  return (
    <Show when={props.chat} keyed>
      {(chat: string) => <Line swarm={props.swarm} chat={chat} />}
    </Show>
  )
}

function Line({ swarm, chat }: { swarm: Swarm; chat: string }) {
  const context = usePlugin()
  const tone = useTone()
  const { current } = useCurrent(swarm.link, () => swarm.planOf(chat), OFTEN)
  const needsPerson = (plan: Plan) => waits(plan) || plan.tasks.some(({ session }) => session?.state === "asking")
  return (
    <Show when={current.value?.plan}>
      {(plan) => (
        <box flexDirection="row" height={1} gap={2} paddingLeft={3} paddingRight={2} marginBottom={1} flexShrink={0} {...useClick(() => void swarm.plans())}>
          <text fg={needsPerson(plan()) ? tone("warning") : context.theme.text.muted} wrapMode="none" truncate flexShrink={1}>
            {summary(plan())}
          </text>
          <text fg={context.theme.text.muted} flexShrink={0}>
            {waits(plan()) ? "/swarm-plan to read it" : "/swarm-plan"}
          </text>
        </box>
      )}
    </Show>
  )
}

/** The agents of a chat's plan, next to that chat. It has the keyboard, so it only opens when the person asks for it. */
export function AgentsPanel(props: { swarm: Swarm; panel: PanelInput }) {
  const { swarm, panel } = props
  const { current } = useCurrent(swarm.link, () => swarm.planOf(panel.sessionID), OFTEN)
  // Stays after the plan has ended, so that it says so.
  let shown = ""
  const id = () => (shown ||= current.value?.plan?.id ?? "")
  return (
    <Show when={id()} fallback={<Close swarm={swarm} />} keyed>
      {(id: string) => <Running swarm={swarm} id={id} first={current.value!.plan!} />}
    </Show>
  )
}

function Close(props: { swarm: Swarm }) {
  const context = usePlugin()
  context.keymap.layer(() => ({ commands: [{ bind: "escape", title: "Close", run: props.swarm.leave }] }))
  return <Keys keys={[["esc", "close"]]} />
}

function Running({ swarm, id, first }: { swarm: Swarm; id: string; first: Plan }) {
  const context = usePlugin()
  const tone = useTone()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => planWith(access, id)), OFTEN, first)
  const [chosen, setChosen] = createSignal(0)
  const [problem, setProblem] = createSignal<string>()
  let list: ScrollBoxRenderable | undefined
  const plan = () => current.value ?? first
  const state = () => stateOfPlan(plan())
  const move = (by: number) => {
    const next = Math.min(Math.max(chosen() + by, 0), plan().tasks.length - 1)
    setChosen(next)
    list?.scrollChildIntoView(`task-${next}`)
  }
  const open = () => {
    const session = plan().tasks[chosen()]?.session
    if (!session) return void setProblem("This agent has no session.")
    context.ui.panel.close()
    void swarm.openRemote(session)
  }
  const read = () => {
    context.ui.panel.close()
    swarm.readPlan(id)
  }
  const end = async () => {
    if (plan().endedAt || !(await askToEnd(context))) return
    setProblem()
    await swarm.endPlan(id).catch((error) => setProblem(reasonOf(error)))
    await refresh()
  }
  context.keymap.layer(() => ({
    commands: [
      { bind: "up", title: "Previous agent", run: () => move(-1) },
      { bind: "down", title: "Next agent", run: () => move(1) },
      { bind: "return", title: "Open the session of this agent", run: open },
      { bind: "v", title: "Read the whole plan", run: read },
      { bind: "e", title: "End the plan", enabled: !plan().endedAt, run: () => void end() },
      { bind: "escape", title: "Close", run: swarm.leave },
    ],
  }))
  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <text fg={context.theme.text.base} flexShrink={0}>
        <b>{nameOf(plan())}</b> <span style={{ fg: tone(state().tone) }}>● {state().label}</span>
      </text>
      <Show when={current.problem} fallback={<Lost swarm={swarm} />}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <scrollbox ref={(it) => (list = it)} flexGrow={1} focusable={false}>
        <For each={plan().tasks}>
          {(task, at) => (
            <box
              id={`task-${at()}`}
              flexDirection="column"
              paddingX={1}
              marginBottom={1}
              backgroundColor={at() === chosen() ? context.theme.background.raised.high : undefined}
              onMouseUp={() => {
                setChosen(at())
                open()
              }}
            >
              <Agent swarm={swarm} plan={plan()} task={task} />
            </box>
          )}
        </For>
      </scrollbox>
      <Show when={problem()}>{(problem) => <text fg={tone("error")} flexShrink={0}>{problem()}</text>}</Show>
      <Keys
        keys={[
          ["enter", "open"],
          ["v", "whole plan"],
          ...(plan().endedAt ? [] : [["e", "end the plan"] as [string, string]]),
          ["esc", "close"],
        ]}
      />
    </box>
  )
}

function Agent(props: { swarm: Swarm; plan: Plan; task: PlanTask }) {
  const context = usePlugin()
  const tone = useTone()
  const state = () => stateOfTask(props.task, props.plan)
  return (
    <>
      <text fg={context.theme.text.base} wrapMode="none" truncate height={1}>
        {inLine(props.task.title)}
      </text>
      <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
        <span style={{ fg: tone(state()?.tone ?? "muted") }}>● {state()?.label}</span> · {inLine(props.task.machineName)}
      </text>
      <Show when={props.task.session?.id} fallback={<Said text={inLine(props.task.problem)} />} keyed>
        {(id: string) => <Latest swarm={props.swarm} id={id} />}
      </Show>
    </>
  )
}

function Said(props: { text: string }) {
  const context = usePlugin()
  return (
    <Show when={props.text}>
      <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
        {props.text}
      </text>
    </Show>
  )
}

/** What an agent wrote or did last, while it does. */
function Latest({ swarm, id }: { swarm: Swarm; id: string }) {
  const [text, setText] = createSignal("")
  const left = new AbortController()
  onCleanup(() => left.abort())
  let all = EMPTY
  void follow(
    (after, signal) => swarm.ask((access) => entries(access, id, after, signal)),
    swarm.link,
    left.signal,
    (change) => {
      if (left.signal.aborted) return
      // Only the end counts here.
      all = newest(change(all), MOST_KEPT)
      setText(latest(all))
    },
  )
  return <Said text={text()} />
}

const MOST_KEPT = 50

/** The last line that an agent wrote, or the last thing that it did. */
export function latest({ items }: Conversation): string {
  const item = items.findLast(({ kind }) => kind === "text" || kind === "tool")
  if (item?.kind === "tool") return inLine(aboutTool(item))
  const lines = item?.kind === "text" ? item.text.split("\n").filter((line) => line.trim()) : []
  return inLine(lines.at(-1)?.trim() ?? "")
}

/** What each tool does, and which part of its input says the most. */
const TOOLS: Record<string, { label: string; about: string }> = {
  edit: { label: "Edit", about: "path" },
  glob: { label: "Find files", about: "pattern" },
  grep: { label: "Search", about: "pattern" },
  read: { label: "Read", about: "path" },
  shell: { label: "Run", about: "command" },
  subagent: { label: "Ask a subagent", about: "description" },
  write: { label: "Write", about: "path" },
}

// Not a plain lookup, because the agent chooses the name.
const known = ({ name }: Tool) => (Object.hasOwn(TOOLS, name) ? TOOLS[name] : undefined)

/** The part of a tool's input that says the most. */
function subjectOf(tool: Tool) {
  const about = known(tool)?.about
  const value = about && tool.input && typeof tool.input === "object" ? (tool.input as Record<string, unknown>)[about] : undefined
  return typeof value === "string" ? value : ""
}

/** What an agent does with a tool, such as "Run npm test". */
const aboutTool = (tool: Tool) => `${known(tool)?.label ?? tool.name} ${subjectOf(tool).split("\n")[0]}`.trim()
