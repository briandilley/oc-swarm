import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js"

import { Keys, Lost, Notice, Readable, reasonOf, useClick, useCurrent, useQuiet, useTone } from "./parts.tsx"
import { askToEnd, count, nameOf, stateOfPlan, stateOfTask, waits } from "./planned.ts"
import { type Machine, machines, type Plan, plan, type PlanTask, type Session } from "./server.ts"
import { stateOf } from "./state.ts"
import { aboutMachine, type Swarm } from "./swarm.ts"
import { inLine } from "./text.ts"
import { aboutPart, asRead, commandsOf } from "./without-asking.ts"

/** How long a changed plan has to be on the screen before someone can approve it, in milliseconds. */
const TIME_TO_NOTICE = 3_000

const at = (time: string) => new Date(time).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })

/** The same words as in the server's web pages. */
const ENDED: Record<NonNullable<Plan["endedBecause"]>, string> = {
  refused: "You refused it, so nothing started.",
  expired: "Nobody approved it for a day, so nothing started.",
  owner: "You ended it.",
  agent: "Your agent in OpenCode ended it.",
  time: "Its time was over.",
  restored: "The server was restored from a backup, which ends all plans for agents.",
}

/** Work for several agents. The person reads all of it here, and only then can have it start. */
export function PlanPage(props: { swarm: Swarm; id: string }) {
  const { swarm, id } = props
  const context = usePlugin()
  const tone = useTone()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => plan(access, id)), 2)
  // Only says more about the machines. The plan is complete without it.
  const { current: known } = useCurrent(swarm.link, () => swarm.ask(machines), 30)
  const state = () => stateOfPlan(current.value!)
  let first: number | undefined
  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <Show when={current.problem} fallback={<Lost swarm={swarm} />}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <Show when={current.value} fallback={<Back swarm={swarm} />}>
        {(plan) => (
          <>
            <box flexDirection="column" flexShrink={0}>
              <text fg={context.theme.text.base}>
                <b>{nameOf(plan())}</b> <span style={{ fg: tone(state().tone) }}>● {state().label}</span>
              </text>
              <text fg={context.theme.text.muted}>
                Your agent in OpenCode{plan().device ? ` on “${inLine(plan().device)}”` : ""} proposed this. Version {plan().version}.
              </text>
            </box>
            {/* Another version is another plan. Nothing that the person read or pressed counts for it. */}
            <Show when={plan().version} keyed>
              {(version: number) => {
                first ??= version
                return (
                  <Show
                    when={waits(plan())}
                    fallback={<Progress swarm={swarm} plan={plan()} machines={known.value ?? []} refresh={refresh} />}
                  >
                    <Decide swarm={swarm} plan={plan()} machines={known.value ?? []} changed={version !== first} refresh={refresh} />
                  </Show>
                )
              }}
            </Show>
          </>
        )}
      </Show>
    </box>
  )
}

function Back(props: { swarm: Swarm }) {
  const context = usePlugin()
  context.keymap.layer(() => ({ commands: [{ bind: "escape", title: "Back", run: props.swarm.leave }] }))
  return <Keys keys={[["esc", "back"]]} />
}

type Shown = {
  swarm: Swarm
  plan: Plan
  machines: Machine[]
  refresh: () => Promise<boolean>
  /** Which agents work without asking, while the person can still choose that. */
  alone?: () => PlanTask[]
}

/** Sends what the person decided, and shows what came of it. */
function useDecision(props: Shown) {
  const [sending, setSending] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  const send = async (decide: () => Promise<unknown>) => {
    if (sending()) return
    setSending(true)
    setProblem()
    try {
      await decide()
    } catch (error) {
      setProblem(reasonOf(error))
    }
    await props.refresh()
    setSending(false)
  }
  return { sending, problem, setProblem, send }
}

function Decide(props: Shown & { changed: boolean }) {
  const { swarm } = props
  const context = usePlugin()
  const tone = useTone()
  const { sending, problem, setProblem, send } = useDecision(props)
  // Nobody can approve something before all of it was on the screen.
  const [read, setRead] = createSignal(false)
  const quiet = useQuiet(/^[arw]$/)
  const [noticed, setNoticed] = createSignal(!props.changed)
  const timer = setTimeout(() => setNoticed(true), TIME_TO_NOTICE)
  onCleanup(() => clearTimeout(timer))
  const lost = () => props.plan.tasks.some(({ problem }) => problem)
  // Only once, so that nothing changes by itself while someone reads it. Older servers offer nothing.
  const [chosen, setChosen] = createSignal(new Map(props.plan.tasks.map(({ id, offer }) => [id, Boolean(offer?.usual)])))
  const mayChoose = () => props.plan.tasks.filter(({ offer }) => offer && !offer.impossible)
  const alone = () => mayChoose().filter(({ id }) => chosen().get(id))
  /** Each part once, for all of their machines together. */
  const warnings = () => [...new Map(alone().flatMap(({ offer }) => offer!.warnings).map((one) => [one.part, one])).values()]
  const change = async () => {
    if (sending()) return
    const all = mayChoose()
    if (!all.length) {
      const why = props.plan.tasks.find(({ offer }) => offer)?.offer?.impossible
      return void setProblem(why ?? "The swarm's server is too old for that. Its agents ask first.")
    }
    const choice = all.length === 1 ? all[0] : context.ui.dialog.select<PlanTask>({
      title: "Change which agent?",
      placeholder: "Search agents",
      options: all.map((one) => ({ title: inLine(one.title), value: one, footer: commandsOf(alone().includes(one)) })),
    })
    const task = await choice
    if (!task) return
    setChosen((now) => new Map(now).set(task.id, !now.get(task.id)))
    setProblem()
  }
  // What is new there has to be on the screen too, also if a machine got another network meanwhile.
  createEffect((before: Set<string>) => {
    const now = new Set(warnings().map(({ part, version }) => `${part} ${version}`))
    if ([...now].some((one) => !before.has(one))) setRead(false)
    return now
  }, new Set<string>())
  const open = () => quiet.ready() && noticed() && !sending()
  const approve = () => {
    if (!open() || lost()) return
    if (!read()) return void setProblem("Read it to the end first, then you can approve it.")
    void send(() => swarm.approve(props.plan, mayChoose().length ? { withoutAsking: alone().map(({ id }) => id), read: asRead(warnings()) } : {}))
  }
  const refuse = () => void (open() && send(() => swarm.endPlan(props.plan.id)))
  // Enter does nothing here, so that nobody starts something by pressing it once more.
  context.keymap.layer(() => ({
    commands: [
      { bind: "a", title: "Approve and start", run: approve },
      { bind: "r", title: "Refuse", run: refuse },
      { bind: "w", title: "Change whether an agent asks first", run: () => void change() },
      { bind: "escape", title: "Decide later", run: swarm.leave },
    ],
  }))
  const Choice = (choice: { bind: string; ready: boolean; run: () => void; children: string }) => (
    <box backgroundColor={context.theme.background.raised.high} paddingX={1} {...useClick(choice.run)}>
      <text fg={choice.ready ? context.theme.text.base : context.theme.text.faint} selectable={false}>
        <b>{choice.bind}</b> {choice.children}
      </text>
    </box>
  )
  return (
    <>
      <Show when={props.changed}>
        <Notice tone="warning">
          <text fg={context.theme.text.base}>This plan was just changed. Read it again before you approve it.</text>
        </Notice>
      </Show>
      <Readable
        seen={() => {
          if (read()) return
          setRead(true)
          setProblem()
        }}
      >
        <Tasks {...props} alone={alone} />
        <box flexDirection="column" flexShrink={0}>
          <text fg={context.theme.text.base}>
            If you approve this, the server starts these agents by itself, with exactly what you see here.
            {alone().length ? "" : " They still ask you before they run commands."}
          </text>
          <Show when={alone().length}>
            <box border={["left"]} borderColor={tone("warning")} paddingLeft={1} marginTop={1} flexDirection="column" flexShrink={0}>
              <text fg={context.theme.text.base}>
                <b>
                  {alone().length === props.plan.tasks.length
                    ? "They work without asking"
                    : `Without asking: ${alone().map(({ title }) => `“${inLine(title)}”`).join(", ")}`}
                </b>
              </text>
              <For each={warnings()}>
                {(one) => (
                  <text fg={context.theme.text.base} marginTop={1}>
                    {aboutPart(one) && <b>{aboutPart(one)}: </b>}
                    {one.text}
                  </text>
                )}
              </For>
              <Show when={alone().length < props.plan.tasks.length}>
                <text fg={context.theme.text.base} marginTop={1}>
                  All others ask you before they run commands. Even so, they can send messages to agents that don't ask, and may share a
                  sandbox with them.
                </text>
              </Show>
            </box>
          </Show>
          <text fg={context.theme.text.base} marginTop={1}>
            After {count(props.plan.hours, "hour")}, all of them stop. That time counts from your approval, also for an agent that has to
            wait for its machine. Together with your agent in OpenCode, they can send each other up to{" "}
            {count(props.plan.messages, "message")}. What you write yourself doesn't count.
          </text>
          <text fg={context.theme.text.muted} marginTop={1} wrapMode="char">
            To choose other limits, approve it at {swarm.server}/plans/{props.plan.id}
          </text>
        </box>
      </Readable>
      <Show when={problem()}>{(problem) => <text fg={tone("error")} flexShrink={0}>{problem()}</text>}</Show>
      <Show when={lost()}>
        <text fg={tone("warning")} flexShrink={0}>This can't start any more. Have your agent propose it again.</text>
      </Show>
      <Show
        when={!sending()}
        fallback={
          <text fg={context.theme.text.muted} flexShrink={0}>
            {swarm.unsure().has(props.plan.id)
              ? "The connection was lost while your answer was sent. Finding out whether it arrived…"
              : "Sending your answer…"}
          </text>
        }
      >
        <box flexDirection="row" flexWrap="wrap" columnGap={1} flexShrink={0}>
          <Show when={!lost()}>
            <Choice bind="a" ready={open() && read()} run={approve}>
              Approve and start
            </Choice>
          </Show>
          <Choice bind="r" ready={open()} run={refuse}>
            Refuse
          </Choice>
        </box>
      </Show>
      <Keys
        keys={[
          ["↑ ↓ pgup pgdn", "read all of it"],
          ...(mayChoose().length ? [["w", "change whether they ask"] as [string, string]] : []),
          ["esc", "decide later"],
        ]}
      />
    </>
  )
}

function Progress(props: Shown) {
  const { swarm } = props
  const context = usePlugin()
  const tone = useTone()
  const { sending, problem, send } = useDecision(props)
  const started = () => props.plan.tasks.flatMap(({ title, session }) => (session ? [{ title, session }] : []))
  const open = async () => {
    const [first, ...more] = started()
    const chosen = more.length
      ? await context.ui.dialog.select<Session>({
          title: "Open which agent?",
          placeholder: "Search agents",
          options: started().map(({ title, session }) => ({
            title: inLine(title),
            value: session,
            description: session.machineName,
            footer: stateOf(session).label,
          })),
        })
      : first?.session
    if (chosen) await swarm.openRemote(chosen)
  }
  const end = async () => {
    if (props.plan.endedAt || sending()) return
    if (await askToEnd(context)) await send(() => swarm.endPlan(props.plan.id))
  }
  context.keymap.layer(() => ({
    commands: [
      { bind: "o", title: "Open the session of an agent", enabled: started().length > 0, run: () => void open() },
      { bind: "e", title: "End the plan", enabled: !props.plan.endedAt, run: () => void end() },
      { bind: "escape", title: "Back", run: swarm.leave },
    ],
  }))
  const about = () => {
    const { endedAt, endedBecause, endsAt, approvedAt, messages, messagesSent } = props.plan
    const sent = approvedAt ? ` ${messagesSent} of ${count(messages, "message")} sent.` : ""
    if (endedAt) return `This plan has ended. ${(endedBecause && ENDED[endedBecause]) ?? ""}${sent}`
    return `This plan runs${endsAt ? ` until ${at(endsAt)}` : ""}.${sent} You can write to each agent in its session. The others go on.`
  }
  return (
    <>
      <text fg={context.theme.text.base} flexShrink={0}>
        {about()}
      </text>
      {/* All of them at once, because a long brief hides the ones below it. */}
      <Show when={props.plan.tasks.length > 1}>
        <box flexDirection="column" flexShrink={0}>
          <For each={props.plan.tasks}>
            {(task) => (
              <text fg={context.theme.text.base} wrapMode="none" truncate height={1}>
                <span style={{ fg: tone(stateOfTask(task, props.plan)?.tone ?? "muted") }}>● {stateOfTask(task, props.plan)?.label}</span>{" "}
                {inLine(task.title)}
              </text>
            )}
          </For>
        </box>
      </Show>
      <Readable>
        <Tasks {...props} />
      </Readable>
      <Show when={problem()}>{(problem) => <text fg={tone("error")} flexShrink={0}>{problem()}</text>}</Show>
      <Show when={sending()}>
        <text fg={context.theme.text.muted} flexShrink={0}>Ending the plan…</text>
      </Show>
      <Keys
        keys={[
          ["↑ ↓ pgup pgdn", "read"],
          ...(started().length ? [["o", "open an agent"] as [string, string]] : []),
          ...(props.plan.endedAt ? [] : [["e", "end the plan"] as [string, string]]),
          ["esc", "back"],
        ]}
      />
    </>
  )
}

function Tasks(props: Shown) {
  return (
    <For each={props.plan.tasks}>
      {(task) => <Task task={task} plan={props.plan} alone={props.alone} machine={props.machines.find(({ id }) => id === task.machineId)} />}
    </For>
  )
}

/** Everything that one agent gets, exactly as the server has it. */
function Task(props: { task: PlanTask; machine: Machine | undefined } & Pick<Shown, "plan" | "alone">) {
  const context = usePlugin()
  const tone = useTone()
  const { task } = props
  const state = () => stateOfTask(task, props.plan)
  const problem = () => task.problem || (!task.session?.endedBecause && !task.session?.offline && task.session?.problem) || ""
  /** Older servers don't say, and their agents always ask. */
  const commands = () => {
    const now = props.alone && task.offer ? props.alone().includes(task) : (task.session?.withoutAsking ?? task.withoutAsking)
    if (now === undefined) return
    const why = props.alone && (now ? task.offer?.means : task.offer?.impossible)
    return [commandsOf(now), why].filter(Boolean).join(". ")
  }
  const model = task.modelName ?? task.model
  // Another shared model has the same connection.
  const gone = task.replacedBy === task.connectionName ? model : task.connectionName
  const facts = (): [string, string][] => [
    ["Machine", [inLine(task.machineName), props.machine && aboutMachine(props.machine)].filter(Boolean).join(", ")],
    [
      "Sandbox",
      task.sandboxName
        ? `“${inLine(task.sandboxName)}”, with the files, tools and sign-ins of your other sessions there`
        : "A new one, only for this agent",
    ],
    [
      "Model",
      task.replacedBy
        ? `${inLine(task.replacedModel ?? "")} from “${inLine(task.replacedBy)}”. You chose this after “${inLine(gone)}” was gone.`
        : `${inLine(model)} from “${inLine(task.connectionName)}”`,
    ],
    ["Repository", task.repository ? inLine(task.repository) : "None, it starts with an empty folder"],
    ...(task.repository ? [["Branch", task.branch ? inLine(task.branch) : "The repository's usual one"] as [string, string]] : []),
    ...(commands() ? [["Commands", commands()!] as [string, string]] : []),
    ["GitHub", task.git ? "It can use your GitHub connection" : "It can't use your GitHub connection"],
    [
      "Shared tools",
      task.tools.length
        ? `${task.tools.map(({ name, device }) => `“${inLine(name)}” on “${inLine(device)}”`).join(", ")}. It asks you first.`
        : "None",
    ],
  ]
  return (
    <box flexDirection="column" flexShrink={0} marginBottom={1}>
      <text fg={context.theme.text.base}>
        <b>{inLine(task.title)}</b>
        <Show when={state()}>{(state) => <span style={{ fg: tone(state().tone) }}> ● {state().label}</span>}</Show>
      </text>
      <Show when={problem()}>{(problem) => <text fg={tone("warning")}>{inLine(problem())}</text>}</Show>
      <For each={facts()}>
        {([name, value]) => (
          <text fg={context.theme.text.base}>
            <span style={{ fg: context.theme.text.muted }}>{name}:</span> {value}
          </text>
        )}
      </For>
      <text fg={context.theme.text.muted}>What it should do:</text>
      <box border={["left"]} borderColor={tone("info")} backgroundColor={context.theme.background.raised.base} paddingX={1} flexShrink={0}>
        <text fg={context.theme.text.base}>{task.brief}</text>
      </box>
    </box>
  )
}
