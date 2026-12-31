import { Alert, Anchor, Badge, Button, Divider, Group, NumberInput, SimpleGrid, Stack, Table, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { Link } from "react-router"

import { type AgentSize, type Limits, type MachineShares, type OwnShare, type PersonOn, request, type Share, type Taken, useApi, useChange } from "../api"
import { bytes, cores, CoresInput, Empty, Gauge, List, Loaded, openForm, Section } from "../parts"

const MB = 1024 ** 2
const tenths = (millis: number) => Math.round(millis / 100) / 10

/** Only what the administrator changed, so that another one can change the rest at the same time. */
const changed = <T extends object>(now: T, before: T) =>
  Object.fromEntries(Object.entries(now).filter(([name, value]) => value !== before[name as keyof T])) as Partial<T>

/** What sandboxes take together, and how much is free. Only machines are shared out. */
export function Capacity(props: { limits: Limits; shares?: MachineShares; taken: Taken; path: string; about: string }) {
  const { limits, shares, taken } = props
  /** `whole` also says what it counts, once in each line. */
  const row = (label: string, used: number | null, most: number | null, show: (amount: number) => string, whole = show) => {
    if (used === null) return <Amount key={label} label={label} about="Unknown while offline" />
    if (most === null) return <Amount key={label} label={label} about={`${whole(used)}, no limit`} />
    const free = `${show(Math.max(most - used, 0))} free`
    return <Gauge key={label} label={label} used={used} total={most} about={`${show(used)} of ${whole(most)}, ${free}`} />
  }
  return (
    <Section
      title="Limits"
      about={props.about}
      action={
        <Button
          size="xs"
          variant="default"
          onClick={() => openForm("Limits", <LimitsForm limits={limits} shares={shares} path={props.path} />)}
        >
          Change limits
        </Button>
      }
    >
      <Stack>
        {shares && row("Sandboxes", taken.sandboxes, shares.maxSandboxes, String)}
        {row("Running sandboxes", taken.running, limits.maxRunning, String)}
        {row("CPU", taken.cpuMillis, limits.maxCpuMillis, (millis) => String(tenths(millis)), (millis) => cores(tenths(millis)))}
        {row("Memory", taken.memoryMb * MB, limits.maxMemoryMb && limits.maxMemoryMb * MB, bytes)}
        {row("Storage", taken.storageBytes, limits.maxStorageMb && limits.maxStorageMb * MB, bytes)}
        {shares && (
          <>
            <Amount label="Each person" about={inWords({ sandboxes: shares.personSandboxes, running: shares.personRunning })} />
            <Amount
              label="Agents at work in one sandbox"
              about={shares.sandboxAgents === null ? "No limit" : `${shares.sandboxAgents} at once`}
            />
          </>
        )}
      </Stack>
    </Section>
  )
}

/** Measured with short conversations, and rounded up: the daemon itself, and each Claude Code at work. */
const DAEMON_MB = 200
const CLAUDE_MB = 130
const LEAST_MB = 1024
const claudes = (memory: number) => Math.max(1, Math.floor((memory - DAEMON_MB) / CLAUDE_MB))
const room = (memory: number) => {
  const count = claudes(memory)
  return `As a rough guide, that is enough for ${count} ${count === 1 ? "session" : "sessions"} at work at once with a Claude plan, or many more with an API key. Long conversations need more memory, so it may be fewer.`
}

/** How much the agents of each person may use on a host. On a Mac without containers, they are directly on it. */
export function AgentDaemons({ size, path, isDirect }: { size: AgentSize; path: string; isDirect: boolean }) {
  return (
    <Section
      title="Agents"
      about={
        isDirect
          ? "Each person's agents run together in one account directly on this Mac, outside of sandboxes. They count toward the limits above with this size while they run, but macOS doesn't keep them to it."
          : "Each person's agents run together in one container, outside of sandboxes. It counts toward the limits above while it runs."
      }
      action={
        <Button size="xs" variant="default" onClick={() => openForm("Agents of each person", <SizeForm size={size} path={path} />)}>
          Change size
        </Button>
      }
    >
      <Stack>
        <Amount label="CPU for each person" about={cores(tenths(size.agentCpuMillis))} />
        <Amount label="Memory for each person" about={bytes(size.agentMemoryMb * MB)} />
        <Text size="sm" c="dimmed">
          {room(size.agentMemoryMb)}
        </Text>
      </Stack>
    </Section>
  )
}

function SizeForm({ size, path }: { size: AgentSize; path: string }) {
  const [processors, setProcessors] = useState<string | number>(size.agentCpuMillis / 1000)
  const [memory, setMemory] = useState<string | number>(size.agentMemoryMb / 1024)
  const megabytes = Math.round(Number(memory) * 1024)
  const save = useChange(
    () =>
      request("PATCH", path, {
        agents: changed<AgentSize>({ agentCpuMillis: Math.round(Number(processors) * 1000), agentMemoryMb: megabytes }, size),
      }),
    { quiet: true, done: () => modals.closeAll() },
  )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Group grow align="start">
          <CoresInput label="CPU" min={0.1} step={0.5} value={processors} onChange={setProcessors} required />
          <NumberInput label="Memory" suffix=" GB" min={LEAST_MB / 1024} step={0.5} value={memory} onChange={setMemory} required />
        </Group>
        {megabytes >= LEAST_MB && <Text size="sm">{room(megabytes)}</Text>}
        <Text size="sm" c="dimmed">
          Nobody's work ends because of this. Less memory only counts once someone's agents had nothing to do for a while.
        </Text>
        <Button type="submit" loading={save.isPending}>
          Save
        </Button>
      </Stack>
    </form>
  )
}

const Amount = ({ label, about }: { label: string; about: string }) => (
  <Group justify="space-between">
    <Text size="sm" fw={500}>
      {label}
    </Text>
    <Text size="sm" c="dimmed">
      {about}
    </Text>
  </Group>
)

const inWords = ({ sandboxes, running }: Share) =>
  `${sandboxes} ${sandboxes === 1 ? "sandbox" : "sandboxes"}, ${running} running at once`

function LimitsForm({ limits, shares, path }: { limits: Limits; shares: MachineShares | undefined; path: string }) {
  const start = (amount: number | null | undefined, unit: number) => (typeof amount === "number" ? amount / unit : "")
  const [sandboxes, setSandboxes] = useState<string | number>(start(shares?.maxSandboxes, 1))
  const [running, setRunning] = useState<string | number>(start(limits.maxRunning, 1))
  const [processors, setProcessors] = useState<string | number>(start(limits.maxCpuMillis, 1000))
  const [memory, setMemory] = useState<string | number>(start(limits.maxMemoryMb, 1024))
  const [storage, setStorage] = useState<string | number>(start(limits.maxStorageMb, 1024))
  const [each, setEach] = useState<string | number>(start(shares?.personSandboxes, 1))
  const [eachRunning, setEachRunning] = useState<string | number>(start(shares?.personRunning, 1))
  const [agents, setAgents] = useState<string | number>(start(shares?.sandboxAgents, 1))
  const end = (amount: string | number, unit: number) => (amount === "" ? null : Math.round(Number(amount) * unit))
  const save = useChange(
    () =>
      request("PATCH", path, {
        limits: changed<Limits>(
          {
            maxRunning: end(running, 1),
            maxCpuMillis: end(processors, 1000),
            maxMemoryMb: end(memory, 1024),
            maxStorageMb: end(storage, 1024),
          },
          limits,
        ),
        ...(shares && {
          shares: changed<MachineShares>(
            {
              maxSandboxes: end(sandboxes, 1),
              personSandboxes: Number(each),
              personRunning: Number(eachRunning),
              sandboxAgents: end(agents, 1),
            },
            shares,
          ),
        }),
      }),
    { quiet: true, done: () => modals.closeAll() },
  )
  const field = { placeholder: "No limit", min: 0 }
  const isZero = (amount: string | number) => amount !== "" && Number(amount) === 0
  const all = shares ? "all sandboxes on this machine" : "all sandboxes and agents on this host"
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Text size="sm">These limits are for {all} together, not for each one. An empty field means no limit.</Text>
        <Group grow align="start">
          {shares && <NumberInput {...field} label="All sandboxes" value={sandboxes} onChange={setSandboxes} allowDecimal={false} />}
          <NumberInput {...field} label="Running sandboxes" value={running} onChange={setRunning} allowDecimal={false} />
          {!shares && <CoresInput {...field} label="CPU" value={processors} onChange={setProcessors} />}
        </Group>
        <SimpleGrid cols={shares ? { base: 2, xs: 3 } : 2}>
          {shares && <CoresInput {...field} label="CPU" value={processors} onChange={setProcessors} />}
          <NumberInput {...field} label="Memory" suffix=" GB" value={memory} onChange={setMemory} />
          <NumberInput {...field} label="Storage" suffix=" GB" value={storage} onChange={setStorage} />
        </SimpleGrid>
        {shares && (
          <>
            <Divider label="For each person, and for each sandbox" labelPosition="left" />
            <ShareFields sandboxes={each} running={eachRunning} setSandboxes={setEach} setRunning={setEachRunning} each />
            <NumberInput
              label="Agents at work in one sandbox"
              description="Sessions share a personal sandbox. Further prompts wait until an agent is done."
              placeholder="No limit"
              min={1}
              value={agents}
              onChange={setAgents}
              allowDecimal={false}
            />
          </>
        )}
        <AboutZero
          running={[running, processors, memory].some(isZero)}
          agents={!shares && [processors, memory].some(isZero)}
          fresh={[sandboxes, storage].some(isZero)}
          each={shares && isZero(each)}
          eachRunning={shares && isZero(eachRunning)}
        />
        <Text size="sm" c="dimmed">
          Existing sandboxes stay as they are. A full storage limit only stops new ones, so these can still grow past it.
        </Text>
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

/** What it does to enter 0, which some people take for "no limit". */
function AboutZero(props: { running: boolean; agents: boolean; fresh: boolean; each?: boolean; eachRunning?: boolean }) {
  const effects = [
    props.running && (props.agents ? "No sandbox and no agent can start here." : "No sandbox can start here."),
    props.fresh && "Nobody can make a new sandbox here.",
    props.each && !props.fresh && "Only people with an exception can make a sandbox here.",
    props.eachRunning && !props.running && "Only people with an exception can start a sandbox here.",
  ].filter(Boolean)
  if (effects.length === 0) return null
  return (
    <Alert color="yellow" role="status" title="0 doesn't mean “no limit”">
      {effects.join(" ")}
    </Alert>
  )
}

function ShareFields(props: {
  sandboxes: string | number
  running: string | number
  setSandboxes: (sandboxes: string | number) => void
  setRunning: (running: string | number) => void
  each?: boolean
}) {
  const label = props.each ? "Each person's" : "Their"
  const field = { min: 0, allowDecimal: false, required: true }
  return (
    <Group grow align="start">
      <NumberInput {...field} label={`${label} sandboxes`} value={props.sandboxes} onChange={props.setSandboxes} />
      <NumberInput {...field} label={`${label} running ones`} value={props.running} onChange={props.setRunning} />
    </Group>
  )
}

/** Who has how much of a machine. Only counts sandboxes, because sessions are private. */
export function People({ people, shares, path }: { people: PersonOn[]; shares: MachineShares; path: string }) {
  const most = shares.maxSandboxes
  const promised = people.filter(({ access }) => access).reduce((sum, { sandboxes }) => sum + sandboxes, 0)
  return (
    <Section title="Shares" about="How many sandboxes each person has here, and how many they may have. Whoever comes first gets a place.">
      {most !== null && promised > most && (
        <Text size="sm" mb="md">
          This machine is overbooked. Everyone together may have {promised} sandboxes, and there is only room for {most}.
        </Text>
      )}
      {people.length === 0 ? (
        <Empty>Nobody yet.</Empty>
      ) : (
        <List head={["Name", "Sandboxes", "Running", ""]}>
          {people.map((person) => (
            <Table.Tr key={person.id}>
              <Table.Td>
                <Group gap="xs">
                  {person.username}
                  {person.exception && <Exception />}
                  {!person.access && (
                    <Badge variant="light" color="gray">
                      No access
                    </Badge>
                  )}
                </Group>
              </Table.Td>
              <ShareCells share={person} />
              <Table.Td ta="right">
                <Button
                  size="xs"
                  variant="default"
                  aria-label={`Change the share of ${person.username}`}
                  onClick={() =>
                    openForm(`Share of ${person.username}`, <ShareForm person={person} path={`${path}/exceptions/${person.id}`} />)
                  }
                >
                  Change
                </Button>
              </Table.Td>
            </Table.Tr>
          ))}
        </List>
      )}
    </Section>
  )
}

const Exception = () => (
  <Badge variant="light" color="blue">
    Exception
  </Badge>
)

const ShareCells = ({ share }: { share: OwnShare }) => (
  <>
    <Table.Td>
      {share.takenSandboxes} of {share.sandboxes}
      {share.botSandboxes > 0 && `, ${share.botSandboxes} of bots`}
    </Table.Td>
    <Table.Td>
      {share.takenRunning} of {share.running}
    </Table.Td>
  </>
)

/** What someone may have on a machine, for themselves. */
export const OwnShareText = ({ share }: { share: OwnShare }) => (
  <Group gap="xs">
    <Text size="sm">
      {share.takenSandboxes} of {share.sandboxes} {share.sandboxes === 1 ? "sandbox" : "sandboxes"}, {share.takenRunning} of{" "}
      {share.running} running
      {share.botSandboxes > 0 && `, ${share.botSandboxes} of your bots`}
    </Text>
    {share.exception && <Exception />}
  </Group>
)

function ShareForm({ person, path }: { person: PersonOn; path: string }) {
  const [sandboxes, setSandboxes] = useState<string | number>(person.sandboxes)
  const [running, setRunning] = useState<string | number>(person.running)
  const save = useChange(
    (share: Share | null) => (share ? request("PUT", path, share) : request("DELETE", path)),
    { quiet: true, done: () => modals.closeAll() },
  )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ sandboxes: Number(sandboxes), running: Number(running) })
      }}
    >
      <Stack>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <ShareFields sandboxes={sandboxes} running={running} setSandboxes={setSandboxes} setRunning={setRunning} />
        <Text size="sm" c="dimmed">
          This is an exception for {person.username} on this machine. Their sandboxes stay as they are, also if there are more.
        </Text>
        <Group justify="flex-end">
          {person.exception && (
            <Button variant="default" onClick={() => save.mutate(null)}>
              Same as everyone
            </Button>
          )}
          <Button type="submit" loading={save.isPending}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

/** What a person may have on each machine, for administrators. */
export function SharesOf({ id }: { id: string }) {
  const machines = useApi<(OwnShare & { id: string; hostId: string; name: string })[]>(`/people/${id}/shares`)
  return (
    <Section title="Shares of machines" about="How many sandboxes they have on each machine they can use, and how many they may have.">
      <Loaded query={machines}>
        {(all) =>
          all.length === 0 ? (
            <Empty>They can't use any machine yet.</Empty>
          ) : (
            <List head={["Machine", "Sandboxes", "Running"]}>
              {all.map((machine) => (
                <Table.Tr key={machine.id}>
                  <Table.Td>
                    <Group gap="xs">
                      <Anchor component={Link} to={`/hosts/${machine.hostId}/machines/${machine.id}`}>
                        {machine.name}
                      </Anchor>
                      {machine.exception && <Exception />}
                    </Group>
                  </Table.Td>
                  <ShareCells share={machine} />
                </Table.Tr>
              ))}
            </List>
          )
        }
      </Loaded>
    </Section>
  )
}
