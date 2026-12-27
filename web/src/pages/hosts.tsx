import {
  Alert,
  Anchor,
  Badge,
  Button,
  Divider,
  Group,
  NumberInput,
  Radio,
  Select,
  Stack,
  Table,
  Text,
  Textarea,
  TextInput,
} from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import {
  client,
  type Group as PeopleGroup,
  type Host,
  type HostWithMachines,
  type MachineSettings,
  type MachineUsage,
  type Person,
  request,
  type System,
  SYSTEMS,
  systemLabel,
  type Usage,
  useApi,
  useChange,
} from "../api"
import {
  bytes,
  confirm,
  Empty,
  Facts,
  Gauge,
  List,
  Loaded,
  NameForm,
  Online,
  openForm,
  Page,
  reveal,
  Section,
  Setting,
  When,
} from "../parts"
import { Capacity } from "./limits"

function HostStatus({ host }: { host: Host }) {
  if (!host.online && host.revoked)
    return (
      <Badge variant="light" color="red">
        Revoked
      </Badge>
    )
  if (!host.online && host.needsUpdate)
    return (
      <Badge variant="light" color="yellow">
        {host.needsUpdate === "worker" ? "Worker needs an update" : "Server needs an update"}
      </Badge>
    )
  if (!host.joined)
    return (
      <Badge variant="light" color="gray">
        Not joined yet
      </Badge>
    )
  return (
    <Group gap={6}>
      <Online online={host.online} />
      {host.draining && <Draining />}
    </Group>
  )
}

const Draining = () => (
  <Badge variant="light" color="yellow">
    Draining
  </Badge>
)

/** Saves from a dialog, then closes it and refreshes the page behind. */
async function saveDialog(save: Promise<unknown>) {
  await save
  modals.closeAll()
  await client.invalidateQueries()
}

export function Hosts() {
  const hosts = useApi<HostWithMachines[]>("/hosts")
  const navigate = useNavigate()
  const add = () =>
    openForm(
      "Add a host",
      <NameForm
        label="Name"
        button="Add host"
        save={async (name) => {
          const { id } = await request<{ id: string }>("POST", "/hosts", { name })
          modals.closeAll()
          navigate(`/hosts/${id}`)
        }}
      />,
    )
  return (
    <Page
      title="Hosts"
      about="A host is a computer that runs our worker. It offers machines for people to use."
      action={<Button onClick={add}>Add host</Button>}
    >
      <Loaded query={hosts}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No hosts yet. Add the first one to give people somewhere to run work.</Empty>
          ) : (
            <List head={["Host", "Status", "CPU", "Memory", "Disk", "Machines"]} minWidth={680}>
              {all.map((host) => (
                <Table.Tr key={host.id}>
                  <Table.Td>
                    <Anchor component={Link} to={`/hosts/${host.id}`}>
                      {host.name}
                    </Anchor>
                  </Table.Td>
                  <Table.Td>
                    <HostStatus host={host} />
                  </Table.Td>
                  <UsageCells usage={host.usage} />
                  <Table.Td>{host.machines.map((machine) => machine.name).join(", ") || "None yet"}</Table.Td>
                </Table.Tr>
              ))}
            </List>
          )
        }
      </Loaded>
    </Page>
  )
}

/** The disk cell shows the fullest one. */
function UsageCells({ usage }: { usage: Usage | null }) {
  const [fullest] = [...(usage?.disks ?? [])].sort((a, b) => b.usedBytes / b.bytes - a.usedBytes / a.bytes)
  return (
    <>
      <Table.Td>{usage && <Gauge compact label="CPU" used={usage.cpuPercent} total={100} />}</Table.Td>
      <Table.Td>
        {usage && <Gauge compact label="Memory" used={usage.memoryUsedBytes} total={usage.memoryBytes} />}
      </Table.Td>
      <Table.Td>
        {fullest && <Gauge compact label={`Disk ${fullest.path}`} used={fullest.usedBytes} total={fullest.bytes} />}
      </Table.Td>
    </>
  )
}

const running = ({ running, sandboxes }: MachineUsage) => `${running} of ${sandboxes} running`

function MachineUsageCells({ usage, host }: { usage: MachineUsage | null; host: Usage | null }) {
  return (
    <>
      <Table.Td>{usage && (usage.sandboxes ? running(usage) : "None")}</Table.Td>
      <Table.Td>
        {usage && host && <Gauge compact label="CPU" used={usage.cpuMillis} total={host.processors * 1000} />}
      </Table.Td>
      <Table.Td>
        {usage && host && <Gauge compact label="Memory" used={usage.memoryBytes} total={host.memoryBytes} />}
      </Table.Td>
      <Table.Td>{usage && bytes(usage.diskBytes)}</Table.Td>
    </>
  )
}

function MachineResources({ usage, host }: { usage: MachineUsage; host: Usage }) {
  return (
    <Section title="Resources" about="What the sandboxes here use together, as a share of the whole host.">
      <Stack>
        <Gauge
          label="CPU"
          used={usage.cpuMillis}
          total={host.processors * 1000}
          about={`${(usage.cpuMillis / 1000).toFixed(1)} of ${host.processors} processors`}
        />
        <Gauge label="Memory" used={usage.memoryBytes} total={host.memoryBytes} />
        <Group justify="space-between">
          <Text size="sm" fw={500}>
            Disk
          </Text>
          <Text size="sm" c="dimmed">
            {bytes(usage.diskBytes)} besides images
          </Text>
        </Group>
        <Group justify="space-between">
          <Text size="sm" fw={500}>
            Sandboxes
          </Text>
          <Text size="sm" c="dimmed">
            {usage.sandboxes ? running(usage) : "None"}
          </Text>
        </Group>
      </Stack>
    </Section>
  )
}

function Resources({ usage }: { usage: Usage }) {
  return (
    <Section title="Resources" about="What the whole computer is using, including work outside the swarm.">
      <Stack>
        <Gauge
          label="CPU"
          used={usage.cpuPercent}
          total={100}
          about={usage.processors === 1 ? "1 processor" : `${usage.processors} processors`}
        />
        <Gauge label="Memory" used={usage.memoryUsedBytes} total={usage.memoryBytes} />
        {usage.disks.map((disk) => (
          <Gauge key={disk.path} label={`Disk ${disk.path}`} used={disk.usedBytes} total={disk.bytes} />
        ))}
      </Stack>
    </Section>
  )
}

export function HostPage() {
  const { id } = useParams()
  const host = useApi<HostWithMachines>(`/hosts/${id}`, 3)
  return <Loaded query={host}>{(host) => <HostDetails host={host} />}</Loaded>
}

function MachineForm(props: {
  initial?: { name: string; system: System }
  button: string
  save: (machine: { name: string; system: System }) => Promise<unknown>
}) {
  const [system, setSystem] = useState<System>(props.initial?.system ?? "linux")
  return (
    <NameForm
      label="Name"
      description="What people see when they pick a machine, such as “Linux containers”"
      initial={props.initial?.name}
      button={props.button}
      save={(name) => saveDialog(props.save({ name, system }))}
    >
      <Select
        label="System"
        data={SYSTEMS}
        value={system}
        onChange={(value) => setSystem(value as System)}
        allowDeselect={false}
      />
    </NameForm>
  )
}

function HostDetails({ host }: { host: HostWithMachines }) {
  const path = `/hosts/${host.id}`
  const navigate = useNavigate()
  const change = useChange((body: { draining?: boolean; aiServices?: Partial<Host["aiServices"]> }) => request("PATCH", path, body))
  const revoke = useChange(() => request("POST", `${path}/revoke`))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate("/hosts") })
  const createCode = useChange(() => request<{ code: string; command: string }>("POST", `${path}/code`), {
    done: ({ code, command }) =>
      reveal({
        title: `Code for ${host.name}`,
        about: "On the host, run this command and enter the code when it asks. The code works once, for one hour, and won't be shown again.",
        items: [
          { label: "Command", value: command },
          { label: "Code", value: code },
        ],
      }),
  })

  return (
    <Page
      title={host.name}
      up={[{ to: "/hosts", label: "Hosts" }]}
      action={
        !host.joined && (
          <Button onClick={() => createCode.mutate()} loading={createCode.isPending}>
            Create a code
          </Button>
        )
      }
      about={!host.joined && "Create a code, then use it on the host to join it to the swarm."}
    >
      <Facts
        facts={[
          ["Status", <HostStatus host={host} />],
          ...(host.joined
            ? ([
                ["Platform", host.platform],
                ["Worker version", host.workerVersion],
              ] as [string, string][])
            : []),
          ...(!host.online && host.lastSeenAt && host.mayWorkUntil
            ? ([
                ["Last seen", <When at={host.lastSeenAt} />],
                ["Work stopped by", <When at={host.mayWorkUntil} />],
              ] as [string, React.ReactNode][])
            : []),
        ]}
      />

      {host.usage && <Resources usage={host.usage} />}

      <Capacity
        limits={host}
        taken={host.taken}
        path={path}
        about="How much all machines here may take together. The rest stays free for this computer's other work."
      />

      <Section
        title="Machines"
        about="Machines are what people pick to run their work. CPU and memory are shares of the whole host."
        action={
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              openForm(
                "Add a machine",
                <MachineForm button="Add machine" save={(machine) => request("POST", `${path}/machines`, machine)} />,
              )
            }
          >
            Add machine
          </Button>
        }
      >
        {host.machines.length === 0 ? (
          <Empty>No machines yet.</Empty>
        ) : (
          <List head={["Machine", "System", "Sandboxes", "CPU", "Memory", "Disk", ""]} minWidth={680}>
            {host.machines.map((machine) => (
              <Table.Tr key={machine.id}>
                <Table.Td>
                  <Anchor component={Link} to={`${path}/machines/${machine.id}`}>
                    {machine.name}
                  </Anchor>
                </Table.Td>
                <Table.Td>{systemLabel(machine.system)}</Table.Td>
                <MachineUsageCells usage={machine.usage} host={host.usage} />
                <Table.Td ta="right">{machine.draining && <Draining />}</Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
      </Section>

      <AiServices host={host} change={(aiServices) => change.mutate({ aiServices })} />

      <Section title="Settings">
        <Setting title="Name" about={host.name}>
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              openForm(
                "Rename host",
                <NameForm
                  label="Name"
                  button="Rename"
                  initial={host.name}
                  save={(name) => saveDialog(request("PATCH", path, { name }))}
                />,
              )
            }
          >
            Rename
          </Button>
        </Setting>
        <Divider />
        <DrainSetting
          draining={host.draining}
          about="Prepare for maintenance. Its machines take no new work, and running work can finish."
          change={(draining) => change.mutate({ draining })}
        />
        <Divider />
        <Setting
          title={`Outage limit: ${host.outageLimitSeconds} seconds`}
          about="If this host loses contact with the server, its work keeps running for this long and then stops. A longer limit rides out restarts, but access you remove during an outage can take that long to apply."
        >
          <Button
            size="xs"
            variant="default"
            onClick={() => openForm("Outage limit", <OutageLimitForm host={host} />)}
          >
            Change
          </Button>
        </Setting>
        {host.joined && (
          <>
            <Divider />
            <Setting
              title="Join again"
              about="Use this if the host was reinstalled or lost its key. The current worker stops working once another joins with the new code."
            >
              <Button size="xs" variant="default" onClick={() => createCode.mutate()}>
                Create a new code
              </Button>
            </Setting>
            <Divider />
            <Setting
              title="Revoke"
              about="Use this if the host was lost or stolen. Its machines and their access stay as they are."
            >
              <Button
                size="xs"
                color="red"
                variant="light"
                onClick={() =>
                  confirm({
                    title: `Revoke ${host.name}?`,
                    text: "It is disconnected at once, its work stops, and it can only return with a new code.",
                    action: "Revoke",
                    run: revoke.mutate,
                  })
                }
              >
                Revoke
              </Button>
            </Setting>
          </>
        )}
        <Divider />
        <Setting title="Remove" about="This disconnects the host and removes its machines for everyone.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${host.name}?`,
                text: host.machines.length
                  ? `This also removes ${host.machines.map((machine) => machine.name).join(", ")} and all sandboxes there.`
                  : "You can add it again later with a new code.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}

/** What an administrator has to know before they allow it. */
const PLAN_FACTS = [
  "Anthropic lets people sign in to an unmodified Claude Code themselves. If you offer this to other people, for example in a company or as a service, you may need Anthropic's approval first.",
  "Everything that an agent reads for its work goes to Anthropic, also code and the output of commands. Each person's own agreement with Anthropic says what happens with it.",
]

function AiServices({ host, change }: { host: Host; change: (services: Partial<Host["aiServices"]>) => void }) {
  const { aiServices, claudeCode } = host
  const allow = () =>
    confirm({
      title: `Allow Claude plans on ${host.name}?`,
      text: (
        <>
          People can then sign in to Claude Code here with their own Claude plan, and their agents use it. The host downloads
          Claude Code from Anthropic, unchanged.
          {PLAN_FACTS.map((fact) => (
            <Text key={fact} size="sm" mt="sm">
              {fact}
            </Text>
          ))}
        </>
      ),
      action: "Allow",
      color: "blue",
      run: () => change({ claudePlans: true }),
    })
  const turnOff = () =>
    confirm({
      title: `Turn off Claude plans on ${host.name}?`,
      text: "Agents that use one stop, and what they were doing isn't finished. People can choose another AI connection for their sessions. Their logins stay on the host until they sign out, so that they can go on if you allow this again.",
      action: "Turn off",
      run: () => change({ claudePlans: false }),
    })
  return (
    <Section title="AI services" about="How people may use AI services on this host, besides their own API keys.">
      <Setting
        title={aiServices.claudePlans ? "Claude plans are allowed" : "Claude plans are off"}
        about="People sign in with their own Claude plan, such as Pro or Max. Each login stays on this host, where only that person's agents can use it."
      >
        <Button size="xs" variant="default" onClick={aiServices.claudePlans ? turnOff : allow}>
          {aiServices.claudePlans ? "Turn off" : "Allow"}
        </Button>
      </Setting>
      {aiServices.claudePlans && host.online && !claudeCode.ready && (
        <Alert color="yellow" title={claudeCode.problem ? "Claude Code can't be used yet" : undefined}>
          {claudeCode.problem || "The host is downloading Claude Code. This takes a few minutes."}
        </Alert>
      )}
    </Section>
  )
}

function DrainSetting(props: { draining: boolean; about: string; change: (draining: boolean) => void }) {
  return (
    <Setting title={props.draining ? "Draining" : "Drain"} about={props.about}>
      <Button size="xs" variant="default" onClick={() => props.change(!props.draining)}>
        {props.draining ? "Stop draining" : "Start draining"}
      </Button>
    </Setting>
  )
}

function OutageLimitForm({ host }: { host: Host }) {
  const [seconds, setSeconds] = useState<string | number>(host.outageLimitSeconds)
  const save = useChange(
    () => request("PATCH", `/hosts/${host.id}`, { outageLimitSeconds: Math.round(Number(seconds)) }),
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
        <NumberInput
          label="Seconds"
          value={seconds}
          onChange={setSeconds}
          error={save.error?.message}
          allowDecimal={false}
          allowNegative={false}
          data-autofocus
          required
        />
        {Number(seconds) > host.outageLimitSeconds && (
          <Text size="sm">
            During an outage, access you remove can take up to {seconds} seconds to apply on this host.
          </Text>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

export function MachineSettingsPage() {
  const { host, id } = useParams()
  const machine = useApi<MachineSettings>(`/hosts/${host}/machines/${id}`)
  return <Loaded query={machine}>{(machine) => <MachineDetails machine={machine} />}</Loaded>
}

const backendLabel = ({ backend, host }: MachineSettings) =>
  host.backends.find(({ name }) => name === backend)?.label ?? backend

function SandboxForm({ path, machine }: { path: string; machine: MachineSettings }) {
  const offered = machine.host.backends.filter(({ systems }) => systems.includes(machine.system))
  const first = offered.find(({ problem }) => !problem) ?? offered[0]
  const [backend, setBackend] = useState(machine.backend ?? first?.name ?? "off")
  const [image, setImage] = useState(machine.image)
  const chosen = offered.find(({ name }) => name === backend)
  const isCurrent = backend === machine.backend
  // What the machine uses now can stay, even if the host doesn't have it any more.
  const ready = chosen?.images ?? []
  const images = ready.length > 0 && isCurrent ? [...new Set([machine.image, ...ready])] : ready
  const canChoose = !chosen?.problem || isCurrent
  const [cpu, setCpu] = useState<string | number>(machine.cpuMillis / 1000)
  const [memory, setMemory] = useState<string | number>(machine.memoryMb / 1024)
  const save = useChange(
    () =>
      request("PATCH", path, {
        sandboxes: {
          backend: backend === "off" ? null : backend,
          image: images.length === 0 || images.includes(image) ? image.trim() : images[0],
          cpuMillis: Math.round(Number(cpu) * 1000),
          memoryMb: Math.round(Number(memory) * 1024),
        },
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
        <Select
          label="Made with"
          data={[
            ...offered.map(({ name, label }) => ({ value: name, label })),
            { value: "off", label: "Off" },
          ]}
          value={backend}
          onChange={(value) => setBackend(value ?? "off")}
          description={
            offered.length === 0 &&
            (machine.host.backends.length === 0
              ? "Connect this host first, to find out what it can use."
              : "This host can't make sandboxes for this machine's system yet.")
          }
          allowDeselect={false}
        />
        {chosen?.problem && (
          <Alert color="yellow" title={`${chosen.label} can't be used on this host yet`}>
            {chosen.problem}
          </Alert>
        )}
        {chosen?.warning && !chosen.problem && (
          <Alert color="yellow" title={`This host can't fully confine ${chosen.label}`}>
            {chosen.warning}
          </Alert>
        )}
        {backend !== "off" && canChoose && (
          <>
            {images.length > 0 ? (
              <Select
                label="Image"
                description="What is ready on the host"
                data={images}
                value={images.includes(image) ? image : images[0]}
                onChange={(value) => setImage(value ?? "")}
                allowDeselect={false}
              />
            ) : (
              <TextInput
                label="Image"
                description="The host downloads it the first time"
                placeholder="debian:stable"
                value={image}
                onChange={(event) => setImage(event.currentTarget.value)}
                required
                autoCapitalize="none"
                spellCheck={false}
              />
            )}
            <Group grow align="start">
              <NumberInput label="CPU for each" value={cpu} onChange={setCpu} min={0.1} step={1} required />
              <NumberInput
                label="Memory for each"
                suffix=" GB"
                value={memory}
                onChange={setMemory}
                description={chosen?.leastMemoryMb ? `At least ${chosen.leastMemoryMb / 1024} GB` : undefined}
                inputWrapperOrder={["label", "input", "description", "error"]}
                min={(chosen?.leastMemoryMb ?? 0) / 1024}
                step={1}
                required
              />
            </Group>
          </>
        )}
        <Text size="sm" c="dimmed">
          Existing sandboxes keep their settings.
        </Text>
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending} disabled={!canChoose}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

function NetworkForm({ path, machine }: { path: string; machine: MachineSettings }) {
  const [access, setAccess] = useState(machine.publicInternet ? "public" : "approved")
  const [list, setList] = useState(machine.destinations.join("\n"))
  const save = useChange(
    () =>
      request("PATCH", path, {
        network: { publicInternet: access === "public", destinations: list.split(/[\s,]+/) },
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
        <Radio.Group label="Sandboxes can connect to" value={access} onChange={setAccess}>
          <Stack gap="xs" mt="xs">
            <Radio value="approved" label="Approved destinations" />
            <Radio
              value="public"
              label="The public internet"
              description="Code in a sandbox could then upload its files to any public server."
            />
          </Stack>
        </Radio.Group>
        {access === "approved" && (
          <Textarea
            label="Approved destinations"
            description="One per line, such as example.com, *.example.com or example.com:8443. Without a port, 80 and 443 are allowed."
            value={list}
            onChange={(event) => setList(event.currentTarget.value)}
            autosize
            minRows={6}
            maxRows={14}
            autoCapitalize="none"
            spellCheck={false}
            styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)", fontSize: "var(--mantine-font-size-xs)" } }}
          />
        )}
        <Text size="sm" c="dimmed">
          This also applies to running sandboxes, for new connections. They can never reach the host or private networks.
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

function MachineDetails({ machine }: { machine: MachineSettings }) {
  const { host } = machine
  const path = `/hosts/${host.id}/machines/${machine.id}`
  const navigate = useNavigate()
  const people = useApi<Person[]>("/people")
  const groups = useApi<PeopleGroup[]>("/groups")
  const [chosen, setChosen] = useState<string | null>(null)
  const give = useChange((holder: string) => request("PUT", `${path}/access/${holder}`), {
    done: () => setChosen(null),
  })
  const take = useChange((holder: string) => request("DELETE", `${path}/access/${holder}`))
  const change = useChange((draining: boolean) => request("PATCH", path, { draining }))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate(`/hosts/${host.id}`) })
  const without = (holder: string) => !machine.access.some((grant) => grant.holder === holder)
  const choices = [
    {
      group: "People",
      items: (people.data ?? [])
        .map((person) => ({ value: `person-${person.id}`, label: person.username }))
        .filter((choice) => without(choice.value)),
    },
    {
      group: "Groups",
      items: (groups.data ?? [])
        .map((group) => ({ value: `group-${group.id}`, label: group.name }))
        .filter((choice) => without(choice.value)),
    },
  ]

  return (
    <Page
      title={machine.name}
      up={[
        { to: "/hosts", label: "Hosts" },
        { to: `/hosts/${host.id}`, label: host.name },
      ]}
    >
      <Facts
        facts={[
          ["Host", <HostStatus host={host} />],
          ["System", systemLabel(machine.system)],
        ]}
      />

      {machine.usage && host.usage && <MachineResources usage={machine.usage} host={host.usage} />}

      <Capacity
        limits={machine}
        taken={machine.taken}
        path={path}
        about="How much sandboxes on this machine may take. Running ones count with everything they may use."
      />

      <Section title="Who can use it" about="Being an administrator doesn't give access by itself. When someone loses access, their sandboxes here stop.">
        {machine.access.length === 0 ? (
          <Empty>Nobody yet.</Empty>
        ) : (
          <List head={["Name", "Type", ""]}>
            {machine.access.map(({ holder, name }) => (
              <Table.Tr key={holder}>
                <Table.Td>{name}</Table.Td>
                <Table.Td>{holder.startsWith("group") ? "Group" : "Person"}</Table.Td>
                <Table.Td ta="right">
                  <Button
                    size="xs"
                    variant="default"
                    aria-label={`Remove ${name}`}
                    onClick={() => take.mutate(holder)}
                  >
                    Remove
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
        <Group align="end" mt="md">
          <Select
            label="Person or group"
            placeholder="Choose who to add"
            data={choices}
            value={chosen}
            onChange={setChosen}
            searchable
            nothingFoundMessage="Nobody else to add"
            style={{ flex: 1 }}
          />
          <Button disabled={!chosen} loading={give.isPending} onClick={() => chosen && give.mutate(chosen)}>
            Give access
          </Button>
        </Group>
      </Section>

      <Section title="Settings">
        <Setting
          title="Sandboxes"
          about={
            machine.backend
              ? `${backendLabel(machine)}, ${machine.image}. Each can use ${machine.cpuMillis / 1000} CPU and ${machine.memoryMb / 1024} GB of memory.`
              : "Nothing can run here until you choose how to make sandboxes."
          }
        >
          <Button
            size="xs"
            variant={machine.backend ? "default" : "filled"}
            aria-label="Set up sandboxes"
            onClick={() => openForm("Sandboxes", <SandboxForm path={path} machine={machine} />)}
          >
            {machine.backend ? "Change" : "Set up"}
          </Button>
        </Setting>
        <Divider />
        <Setting
          title="Internet access"
          about={
            machine.publicInternet
              ? "Sandboxes can connect anywhere on the public internet."
              : machine.destinations.length === 0
                ? "Sandboxes can't connect anywhere."
                : `Sandboxes can only connect to ${machine.destinations.length} approved ${machine.destinations.length === 1 ? "destination" : "destinations"}.`
          }
        >
          <Button
            size="xs"
            variant="default"
            aria-label="Change internet access"
            onClick={() => openForm("Internet access", <NetworkForm path={path} machine={machine} />)}
          >
            Change
          </Button>
        </Setting>
        <Divider />
        <Setting title="Name and system" about={`${machine.name}, ${systemLabel(machine.system)}`}>
          <Button
            size="xs"
            variant="default"
            onClick={() =>
              openForm(
                "Change machine",
                <MachineForm
                  initial={machine}
                  button="Save"
                  save={(description) => request("PATCH", path, { description })}
                />,
              )
            }
          >
            Change
          </Button>
        </Setting>
        <Divider />
        <DrainSetting
          draining={machine.draining}
          about={
            machine.hostDraining
              ? "Its whole host is draining, so it already takes no new work."
              : "Prepare for maintenance. It takes no new work, and running work can finish."
          }
          change={(draining) => change.mutate(draining)}
        />
        <Divider />
        <Setting title="Remove" about="Nobody will be able to use this machine.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${machine.name}?`,
                text: "This removes it for everyone, along with who may use it and all sandboxes on it.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}
