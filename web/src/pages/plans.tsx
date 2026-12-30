import { Alert, Anchor, Badge, Button, Code, Group, NumberInput, Select, Stack, Table, Text } from "@mantine/core"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useParams } from "react-router"

import { inLine, visible } from "../../../plugin/src/text"
import { type AgentPlan, type Machine, type OpenAgentPlan, type PlanTask, request, useApi, useChange } from "../api"
import { describeNetwork, DIRECTLY } from "../network"
import { confirm, Empty, Facts, List, Loaded, Page, Section, When } from "../parts"
import { asRead, commandsOf } from "../../../plugin/src/without-asking"
import { Warnings } from "../without-asking"
import { SessionNote, SessionState } from "./sessions"

/** How long a changed plan has to be on the screen before someone can approve it. */
const TIME_TO_NOTICE = 3_000

const count = (amount: number, what: string) => `${amount} ${what}${amount === 1 ? "" : "s"}`

/** AI services have plans too, so this always says that it is about agents. */
export const planName = ({ tasks }: AgentPlan) => `Plan for ${count(tasks.length, "agent")}`

export const waitsForApproval = (plan: AgentPlan) => !plan.approvedAt && !plan.endedAt

const ENDED: Record<NonNullable<AgentPlan["endedBecause"]>, { label: string; why: string }> = {
  refused: { label: "Refused", why: "You refused it, so nothing started." },
  expired: { label: "Too old", why: "Nobody approved it for a day, so nothing started." },
  owner: { label: "Ended", why: "You ended it." },
  agent: { label: "Ended", why: "Your agent in OpenCode ended it." },
  time: { label: "Ended", why: "Its time was over." },
  restored: { label: "Ended", why: "The server was restored from a backup, which ends all plans for agents." },
}

function PlanState({ plan }: { plan: AgentPlan }) {
  const [label, color] = plan.endedBecause
    ? [ENDED[plan.endedBecause].label, "gray"]
    : plan.approvedAt
      ? ["Running", "blue"]
      : ["Waits for you", "yellow"]
  return (
    <Badge variant="light" color={color}>
      {label}
    </Badge>
  )
}

export function AgentPlans() {
  const plans = useApi<AgentPlan[]>("/delegations")
  return (
    <Page
      title="Plans for agents"
      up={[{ to: "/sessions", label: "Sessions" }]}
      about="When your agent in OpenCode wants several others to work on something, you approve that here or there. Plans go away 30 days after they ended. Their sessions stay."
    >
      <Loaded query={plans}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No plans yet.</Empty>
          ) : (
            <List head={["Plan", "Status", "Proposed"]} minWidth={480}>
              {all.map((plan) => (
                <Table.Tr key={plan.id}>
                  <Table.Td style={{ overflowWrap: "anywhere" }}>
                    <Anchor component={Link} to={`/plans/${plan.id}`}>
                      {planName(plan)}
                    </Anchor>
                    <Text size="xs" c="dimmed">
                      {plan.tasks.map(({ title }) => inLine(title)).join(", ")}
                    </Text>
                  </Table.Td>
                  <Table.Td>
                    <PlanState plan={plan} />
                  </Table.Td>
                  <Table.Td>
                    <When at={plan.proposedAt} />
                  </Table.Td>
                </Table.Tr>
              ))}
            </List>
          )
        }
      </Loaded>
    </Page>
  )
}

/** Says on other pages that something waits. */
export function PlansWaiting() {
  const plans = useApi<AgentPlan[]>("/delegations")
  return plans.data?.filter(waitsForApproval).map((plan) => (
    <Alert key={plan.id} role="region" color="yellow" title={`${planName(plan)} waits for your approval`}>
      <Button size="xs" component={Link} to={`/plans/${plan.id}`}>
        Read it
      </Button>
    </Alert>
  ))
}

export function AgentPlanPage() {
  const id = useParams().id ?? ""
  const plan = useApi<OpenAgentPlan>(`/delegations/${id}`, 2)
  const machines = useApi<Machine[]>("/machines", 30)
  return <Loaded query={plan}>{(plan) => <Plan key={plan.id} plan={plan} machines={machines.data ?? []} />}</Loaded>
}

function Plan({ plan, machines }: { plan: OpenAgentPlan; machines: Machine[] }) {
  // What the person has had time to read. The first one was there when they came.
  const [first] = useState(plan.version)
  // What working without asking means there can change too, such as with the network of a machine.
  const now = JSON.stringify([plan.version, plan.tasks.map(({ offer }) => asRead(offer?.warnings ?? []))])
  const [noticed, setNoticed] = useState(now)
  useEffect(() => {
    if (noticed === now) return
    const timer = setTimeout(() => setNoticed(now), TIME_TO_NOTICE)
    return () => clearTimeout(timer)
  }, [noticed, now])
  return (
    <Page
      title={planName(plan)}
      up={[
        { to: "/sessions", label: "Sessions" },
        { to: "/plans", label: "Plans for agents" },
      ]}
      about={
        <>
          Your agent in OpenCode{plan.device && ` on “${inLine(plan.device)}”`} proposed this on <When at={plan.proposedAt} />
          . Version {plan.version}.
        </>
      }
      action={<PlanState plan={plan} />}
    >
      {waitsForApproval(plan) && plan.version !== first && (
        <Alert color="yellow" role="alert" title="This plan was just changed">
          Read it again before you approve it. This is version {plan.version}.
        </Alert>
      )}
      {waitsForApproval(plan) ? (
        <Waiting key={plan.version} plan={plan} machines={machines} ready={noticed === now} />
      ) : (
        <>
          <Tasks plan={plan} machines={machines} />
          <Progress plan={plan} />
        </>
      )}
    </Page>
  )
}

type HowTo = { of: (task: PlanTask) => boolean; change: (task: PlanTask, on: boolean) => void }

/** Every version is another plan, so nothing that someone chose for one counts for the next. */
function Waiting({ plan, machines, ready }: { plan: OpenAgentPlan; machines: Machine[]; ready: boolean }) {
  // Only once, so that nothing changes by itself while someone reads it.
  const [chosen, setChosen] = useState(() => new Map(plan.tasks.map(({ id, offer }) => [id, Boolean(offer?.usual)])))
  const how: HowTo = {
    of: ({ id, offer }) => !offer?.impossible && Boolean(chosen.get(id)),
    change: ({ id }, on) => setChosen((chosen) => new Map(chosen).set(id, on)),
  }
  return (
    <>
      <Tasks plan={plan} machines={machines} how={how} />
      <Decide plan={plan} ready={ready} how={how} />
    </>
  )
}

const Tasks = ({ plan, machines, how }: { plan: AgentPlan; machines: Machine[]; how?: HowTo }) =>
  plan.tasks.map((task) => (
    <Task key={task.id} plan={plan} task={task} machine={machines.find(({ id }) => id === task.machineId)} how={how} />
  ))

/** What an agent does about commands. The person chooses it, until they have approved the plan. */
function Commands({ task, how }: { task: PlanTask; how: HowTo | undefined }) {
  if (!how || !task.offer) return commandsOf(task.session?.withoutAsking ?? task.withoutAsking)
  const { impossible, means } = task.offer
  const on = how.of(task)
  return (
    <>
      <Select
        size="xs"
        maw={220}
        aria-label={`Commands of ${inLine(task.title)}`}
        data={[false, true].map((on) => ({ value: String(on), label: commandsOf(on), disabled: on && Boolean(impossible) }))}
        value={String(on)}
        onChange={(value) => how.change(task, value === "true")}
        allowDeselect={false}
      />
      {(impossible || on) && (
        <Text size="xs" c="dimmed" mt={4}>
          {impossible ?? means}
        </Text>
      )}
    </>
  )
}

type TaskProps = { plan: AgentPlan; task: PlanTask; machine: Machine | undefined; how: HowTo | undefined }

/** Everything that one agent gets, exactly as the server has it. */
function Task({ plan, task, machine, how }: TaskProps) {
  const { session } = task
  // A session that waits for a place says so itself.
  const problem = task.problem || (session && !session.offline && !session.endedBecause && session.problem)
  // Another shared model has the same connection.
  const gone = task.replacedBy === task.connectionName ? task.modelName : task.connectionName
  const model = task.replacedBy ? (
    <>
      {inLine(task.replacedModel ?? "")} from “{inLine(task.replacedBy)}”. You chose this after “{inLine(gone)}”
      was gone.
    </>
  ) : (
    `${inLine(task.modelName)} from “${inLine(task.connectionName)}”`
  )
  const sandbox = task.sandboxName
    ? `“${inLine(task.sandboxName)}”, with the files, tools and sign-ins of your other sessions there`
    : "A new one, only for this agent"
  const network = machine && describeNetwork(machine)
  const facts: Parameters<typeof Facts>[0]["facts"] = [
    ["Machine", inLine(task.machineName)],
    ["Sandbox", sandbox],
    ...(machine?.direct ? [["Runs", `${DIRECTLY}, which keeps less apart than a container or virtual machine`] as [string, string]] : []),
    ...(network ? [["Network", network] as [string, string]] : []),
    ["Model", model],
    ["Repository", task.repository ? inLine(task.repository.replace("https://", "")) : "None, it starts with an empty folder"],
    ...(task.repository ? [["Branch", task.branch ? inLine(task.branch) : "The repository's usual one"] as [string, string]] : []),
    ["Commands", <Commands task={task} how={how} />],
    ["GitHub", task.git ? "It can use your GitHub connection" : "It can't use your GitHub connection"],
    [
      "Shared tools",
      task.tools.length > 0
        ? `${task.tools.map(({ name, device }) => `“${inLine(name)}” on “${inLine(device)}”`).join(", ")}. It asks you first.`
        : "None",
    ],
  ]
  return (
    <Section
      title={inLine(task.title)}
      action={
        session ? (
          <Group gap="xs">
            <SessionState session={session} />
            <Button size="xs" variant="default" component={Link} to={`/sessions/${session.id}`}>
              Open its session
            </Button>
          </Group>
        ) : (
          plan.approvedAt && (
            <Badge variant="light" color="gray">
              {task.state === "started" ? "Session deleted" : task.state === "failed" || plan.endedAt ? "Didn't start" : "Waiting"}
            </Badge>
          )
        )
      }
    >
      <Stack gap="sm" style={{ overflowWrap: "anywhere" }}>
        {problem && (
          <Alert color="yellow">
            <Text size="sm">{inLine(problem)}</Text>
          </Alert>
        )}
        {!problem && session && <SessionNote session={session} />}
        <Facts facts={facts} />
        <Text size="sm" fw={500}>
          What it should do
        </Text>
        <Code block style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
          {visible(task.brief)}
        </Code>
      </Stack>
    </Section>
  )
}

function Decide({ plan, ready, how }: { plan: OpenAgentPlan; ready: boolean; how: HowTo }) {
  const [hours, setHours] = useState<number | string>(plan.hours)
  const [messages, setMessages] = useState<number | string>(plan.messages)
  const alone = plan.tasks.filter(how.of)
  // Each part once, for all of their machines together.
  const all = new Map(alone.flatMap(({ offer }) => offer?.warnings ?? []).map((one) => [one.part, one]))
  const warnings = [...all.values()]
  const approve = useChange(
    () =>
      request("POST", `/delegations/${plan.id}/approve`, {
        version: plan.version,
        hours,
        messages,
        withoutAsking: alone.map(({ id }) => id),
        read: asRead(warnings),
      }),
    { quiet: true },
  )
  const refuse = useChange(() => request("POST", `/delegations/${plan.id}/end`, {}))
  const lost = plan.tasks.some(({ problem }) => problem)
  const known = typeof hours === "number" && typeof messages === "number"
  return (
    <Section
      title="Approve this plan?"
      about={`The server then starts these agents by itself, with exactly what you see here.${alone.length === 0 ? " They still ask you before they run commands." : ""}`}
    >
      <Stack>
        {alone.length > 0 && (
          <Alert
            color="yellow"
            title={
              alone.length === plan.tasks.length
                ? "They work without asking"
                : `Without asking: ${alone.map(({ title }) => `“${inLine(title)}”`).join(", ")}`
            }
          >
            <Warnings all={warnings} />
            {alone.length < plan.tasks.length && (
              <Text size="sm" mt="xs">
                All others ask you before they run commands. Even so, they can send messages to agents that don't ask, and
                may share a sandbox with them.
              </Text>
            )}
          </Alert>
        )}
        <Group align="flex-start">
          <NumberInput
            label="Hours"
            description={`Up to ${plan.mostHours}`}
            value={hours}
            onChange={setHours}
            min={1}
            max={plan.mostHours}
            allowDecimal={false}
            w={160}
          />
          <NumberInput
            label="Messages"
            description={`Up to ${plan.mostMessages}`}
            value={messages}
            onChange={setMessages}
            min={0}
            max={plan.mostMessages}
            allowDecimal={false}
            w={160}
          />
        </Group>
        <Text size="sm" c="dimmed">
          The time counts from your approval, also for an agent that has to wait for its machine. Then all of them stop. Messages
          are those that these agents and your agent in OpenCode send each other. What you write yourself doesn't count.
        </Text>
        {lost && <Text size="sm">This can't start any more. Have your agent propose it again.</Text>}
        {approve.error && (
          <Alert color="red" role="alert">
            {approve.error.message}
          </Alert>
        )}
        <Group>
          <Button
            disabled={!ready || !known || lost || refuse.isPending}
            loading={approve.isPending}
            onClick={() => approve.mutate()}
          >
            Approve and start
          </Button>
          <Button
            variant="light"
            color="red"
            disabled={approve.isPending}
            loading={refuse.isPending}
            onClick={() => refuse.mutate()}
          >
            Refuse
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

function Progress({ plan }: { plan: AgentPlan }) {
  const end = useChange(() => request("POST", `/delegations/${plan.id}/end`, {}))
  const why = plan.endedBecause && ENDED[plan.endedBecause].why
  return (
    <Section
      title={plan.endedAt ? "This plan has ended" : "This plan runs"}
      about={why ?? "You can open each session and write to its agent. The others go on."}
      action={
        !plan.endedAt && (
          <Button
            size="xs"
            color="red"
            variant="light"
            loading={end.isPending}
            onClick={() =>
              confirm({
                title: "End this plan?",
                text: "All of its agents stop, and those that wait never start. Their sessions and files stay, and you can go on with each of them.",
                action: "End the plan",
                run: () => end.mutate(),
              })
            }
          >
            End the plan
          </Button>
        )
      }
    >
      <Facts
        facts={[
          ...(plan.approvedAt ? [["Approved", <When at={plan.approvedAt} />] as [string, ReactNode]] : []),
          ...(plan.endedAt
            ? [["Ended", <When at={plan.endedAt} />] as [string, ReactNode]]
            : plan.endsAt
              ? [["Ends by itself", <When at={plan.endsAt} />] as [string, ReactNode]]
              : []),
          ...(plan.approvedAt
            ? [["Messages", `${plan.messagesSent} of ${plan.messages} sent`] as [string, ReactNode]]
            : []),
        ]}
      />
    </Section>
  )
}
