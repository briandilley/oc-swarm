import {
  Alert,
  Anchor,
  Button,
  Collapse,
  Divider,
  Group,
  NumberInput,
  Radio,
  SegmentedControl,
  Select,
  Stack,
  Switch,
  Table,
  Text,
  Textarea,
} from "@mantine/core"
import { useDisclosure, useLocalStorage } from "@mantine/hooks"
import { modals } from "@mantine/modals"
import { type ReactNode, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import {
  type AgentText,
  type Backend,
  client,
  DIRECT,
  type Group as PeopleGroup,
  type Host,
  type HostAddress,
  type HostDetails as HostWithDetails,
  type HostWithMachines,
  type Status,
  type MachineSettings,
  type MachineUsage,
  type Person,
  type RootChoice,
  request,
  type System,
  SYSTEMS,
  systemLabel,
  type Usage,
  useApi,
  useChange,
} from "../api"
import { NETWORKS } from "../network"
import {
  bytes,
  confirm,
  cores,
  CoresInput,
  Empty,
  Facts,
  Gauge,
  List,
  Loaded,
  NameForm,
  openForm,
  Page,
  reveal,
  Section,
  Setting,
  ToCopy,
  When,
  withoutSlash,
} from "../parts"
import { WhoCanUse } from "./access"
import { aboutText } from "./agent-text"
import { DirectIsOff, DirectSandboxes, putsAgentsOnHost } from "./direct"
import { Draining, fullestDisk, HostStatus } from "./host-status"
import { HostsMap } from "./hosts-map"
import { type Image, ImageFields, ImageSetup, imageOf } from "./image-setup"
import { AgentDaemons, Capacity, People } from "./limits"

/** Saves from a dialog, then closes it and refreshes the page behind. */
async function saveDialog(save: Promise<unknown>) {
  await save
  modals.closeAll()
  await client.invalidateQueries()
}

export function Hosts() {
  const hosts = useApi<HostWithMachines[]>("/hosts")
  // Only this browser knows it, and shows it from the start.
  const [view, setView] = useLocalStorage<string>({ key: "hosts-view", defaultValue: "Map", getInitialValueInEffect: false })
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
      action={
        <Group gap="xs">
          <Button component={Link} to="/hosts/opencode" variant="default">
            OpenCode
          </Button>
          <Button component={Link} to="/hosts/agent-text" variant="default">
            What agents are told
          </Button>
          <Button onClick={add}>Add host</Button>
        </Group>
      }
    >
      <Loaded query={hosts}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No hosts yet. Add the first one to give people somewhere to run work.</Empty>
          ) : (
            <Stack>
              <SegmentedControl
                aria-label="View"
                data={["Map", "Table"]}
                value={view === "Table" ? "Table" : "Map"}
                onChange={setView}
                style={{ alignSelf: "flex-start" }}
              />
              {view === "Table" ? <HostsTable hosts={all} /> : <HostsMap hosts={all} />}
            </Stack>
          )
        }
      </Loaded>
    </Page>
  )
}

const HostsTable = ({ hosts }: { hosts: HostWithMachines[] }) => (
  <List head={["Host", "Status", "CPU", "Memory", "Disk", "Machines"]} minWidth={680}>
    {hosts.map((host) => (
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

/** The disk cell shows the fullest one. */
function UsageCells({ usage }: { usage: Usage | null }) {
  const fullest = fullestDisk(usage)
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
          about={`${(usage.cpuMillis / 1000).toFixed(1)} of ${cores(host.processors)}`}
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

function Resources({ usage, setupsBytes }: { usage: Usage; setupsBytes: number | null }) {
  return (
    <Section title="Resources" about="What the whole computer is using, including work outside the swarm.">
      <Stack>
        <Gauge
          label="CPU"
          used={usage.cpuPercent}
          total={100}
          about={cores(usage.processors)}
        />
        <Gauge label="Memory" used={usage.memoryUsedBytes} total={usage.memoryBytes} />
        {usage.disks.map((disk) => (
          <Gauge key={disk.path} label={`Disk ${disk.path}`} used={disk.usedBytes} total={disk.bytes} />
        ))}
        {setupsBytes !== null && setupsBytes > 0 && (
          <Text size="sm" c="dimmed">
            {bytes(setupsBytes)} of that is what the scripts of its machines added to their images.
          </Text>
        )}
      </Stack>
    </Section>
  )
}

export function HostPage() {
  const { id } = useParams()
  const host = useApi<HostWithDetails>(`/hosts/${id}`, 3)
  return <Loaded query={host}>{(host) => <HostDetails host={host} />}</Loaded>
}

function MachineForm(props: {
  host: Host
  initial?: { name: string; system: System }
  button: string
  save: (machine: { name: string; system: System }) => Promise<unknown>
}) {
  const { backends, direct } = props.host
  // Every Mac names the way directly on it, also if nobody has set that up there.
  const isThere = ({ name, problem }: Backend) => name !== DIRECT || direct || !problem
  const runs = backends.length > 0 ? backends.filter(isThere).flatMap(({ systems }) => systems) : ["linux"]
  // What a machine has already can stay.
  const offered = SYSTEMS.filter(({ value }) => runs.includes(value) || value === props.initial?.system)
  const [system, setSystem] = useState<System>(props.initial?.system ?? offered[0]?.value ?? "linux")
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
        description={
          backends.length === 0
            ? "More may show here once this host has connected"
            : offered.length === 1 && "The only one that this host can run"
        }
        data={offered}
        value={system}
        onChange={(value) => setSystem(value as System)}
        allowDeselect={false}
      />
    </NameForm>
  )
}

/** Without anything about whose they were. */
function Unowned({ host }: { host: HostWithDetails }) {
  const status = useApi<Status>("/status", 60)
  const { count, diskBytes, mark } = host.unowned
  const remove = useChange((seen: { mark: string }) => request("POST", `/hosts/${host.id}/delete-unowned`, seen))
  const what = count === 1 ? "1 sandbox" : `${count} sandboxes`
  return (
    <Section
      title="Sandboxes without an owner"
      about={`This host has them, but the server doesn't know whose they are. That can happen after you restore a backup. They are stopped, and nobody can use them.${status.data?.closed ? " You can delete them once the server is open." : ""}`}
    >
      <Setting title={what} about={diskBytes ? `${bytes(diskBytes)} on this host` : "Not measured yet"}>
        <Button
          size="xs"
          color="red"
          variant="light"
          disabled={status.data?.closed}
          onClick={() =>
            confirm({
              title: `Delete ${what} without an owner?`,
              text: "They can have work that isn't anywhere else, so ask the people who used this host first. You can't undo this.",
              action: "Delete",
              // What the question is about, even if there are others by the time of the answer.
              run: () => remove.mutate({ mark }),
            })
          }
        >
          Delete
        </Button>
      </Setting>
    </Section>
  )
}

/** Whatever only listens on this computer stays closed until an administrator adds it here. */
function ModelAddresses({ host, all }: { host: Host; all: HostAddress[] }) {
  const path = `/hosts/${host.id}/model-addresses`
  const remove = useChange((id: string) => request("DELETE", `${path}/${id}`))
  return (
    <Section
      title="Model servers that this host reaches"
      about="Only these addresses can be used from this host. Everyone who may add model servers can share models from them."
      action={
        <Button
          size="xs"
          variant="default"
          onClick={() =>
            openForm(
              "Add an address",
              <NameForm
                label="Address"
                description="With its port, as this host reaches it. It can be on the host itself, also if it only listens there, or in the host's network."
                placeholder="127.0.0.1:11434"
                maxLength={300}
                button="Add address"
                save={(address) => saveDialog(request("POST", path, { address }))}
              >
                <Text size="sm">
                  Everyone who may add model servers can then use what answers there, but only to ask models and list them.
                </Text>
              </NameForm>,
            )
          }
        >
          Add address
        </Button>
      }
    >
      {host.reachesModels === false && (
        <Alert color="yellow" mb="sm">
          This host needs an update first. Its worker is too old for model servers.
        </Alert>
      )}
      {all.length === 0 ? (
        <Empty>None. The host sends no requests to models.</Empty>
      ) : (
        <List head={["Address", "Published models", ""]}>
          {all.map(({ id, address, models }) => (
            <Table.Tr key={id}>
              <Table.Td style={{ overflowWrap: "anywhere" }}>{withoutSlash(address)}</Table.Td>
              <Table.Td style={{ overflowWrap: "anywhere" }}>{models.join(", ") || "None"}</Table.Td>
              <Table.Td ta="right">
                <Button
                  size="xs"
                  variant="default"
                  aria-label={`Remove ${withoutSlash(address)}`}
                  onClick={() =>
                    confirm({
                      title: `Remove ${withoutSlash(address)}?`,
                      text: models.length
                        ? `Nobody can use ${models.join(", ")} any more, and answers from there stop now. The settings stay, so it all works again if you add the address again.`
                        : "No published model uses it.",
                      action: "Remove",
                      run: () => remove.mutate(id),
                    })
                  }
                >
                  Remove
                </Button>
              </Table.Td>
            </Table.Tr>
          ))}
        </List>
      )}
    </Section>
  )
}

const GET_FILES = "git clone https://github.com/briandilley/oc-swarm.git\ncd oc-swarm"

function Another({ way, children }: { way: string; children: ReactNode }) {
  const [opened, { toggle }] = useDisclosure(false)
  return (
    <div>
      <Anchor component="button" type="button" size="sm" onClick={toggle} aria-expanded={opened}>
        {way}
      </Anchor>
      <Collapse expanded={opened}>
        <Stack gap="xs" mt="xs">
          {children}
        </Stack>
      </Collapse>
    </div>
  )
}

function ByHand({ command }: { command: string }) {
  return (
    <Another way="By hand">
      <Text size="sm">
        For a Linux computer without systemd. Build the worker there first, as the guide says. Then run this instead, and enter the
        same code. A worker that you start by hand also needs something that keeps it running.
      </Text>
      <ToCopy label="Command by hand" value={command} />
    </Another>
  )
}

/** For people who change the source, and for a server that somebody built from it. */
function FromSource({ command }: { command: string }) {
  return (
    <Another way="From a copy of the source">
      <Text size="sm">For people who change the swarm themselves. Run these instead, and enter the same code.</Text>
      <ToCopy label="Get the source, if it isn't there yet" value={GET_FILES} />
      <ToCopy label="Command in that copy" value={command} />
    </Another>
  )
}

type JoinCode = { code: string; install?: string; command: string; fromSource: string; byHand: string }

function HostDetails({ host }: { host: HostWithDetails }) {
  const path = `/hosts/${host.id}`
  const navigate = useNavigate()
  const reached = useApi<HostAddress[]>(`${path}/model-addresses`)
  const change = useChange((body: { draining: boolean }) => request("PATCH", path, body))
  const revoke = useChange(() => request("POST", `${path}/revoke`))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate("/hosts") })
  const createCode = useChange(() => request<JoinCode>("POST", `${path}/code`), {
    done: ({ code, install, command, fromSource, byHand }) => {
      // Without this, it would only update a host that has joined.
      const whole = (command: string) => (host.joined ? `${command} --join-again` : command)
      reveal({
        title: `Code for ${host.name}`,
        about: "On the host, a Linux computer or a Mac with Apple silicon, run these commands and enter the code when it asks. The code works once, for one hour, and won't be shown again.",
        items: [
          ...(install
            ? [
                { label: "Get the program oc-swarm in this server's version", value: install },
                { label: "Command", value: whole(command) },
              ]
            : [
                { label: "Get the swarm's files, if they aren't there yet", value: GET_FILES },
                { label: "Command", value: whole(fromSource) },
              ]),
          { label: "Code", value: code },
        ],
        more: (
          <>
            {install && <FromSource command={whole(fromSource)} />}
            <ByHand command={byHand} />
          </>
        ),
      })
    },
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

      {host.usage && <Resources usage={host.usage} setupsBytes={host.setupsBytes} />}

      <Capacity
        limits={host}
        taken={host.taken}
        path={path}
        about="How much all machines here may take together. The rest stays free for this computer's other work."
      />

      <AgentDaemons size={host} path={path} isDirect={putsAgentsOnHost(host)} />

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
                <MachineForm host={host} button="Add machine" save={(machine) => request("POST", `${path}/machines`, machine)} />,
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

      <Loaded query={reached}>{(all) => <ModelAddresses host={host} all={all} />}</Loaded>

      <DirectSandboxes host={host} />

      {host.unowned.count > 0 && <Unowned host={host} />}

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
        <Divider />
        <Setting
          title={`Unused sandboxes sleep after ${host.idleMinutes} minutes`}
          about={`This frees their place and ends what runs in them. Files stay, and the next prompt wakes them up. If another session of their owner needs the place, they sleep after 2 minutes. Sandboxes for a single session only sleep then, except those of bots. ${
            host.mostAwakeHours ? `People can keep theirs running for up to ${host.mostAwakeHours} hours.` : "People can't keep theirs running."
          }`}
        >
          <Button
            size="xs"
            variant="default"
            aria-label="Change when unused sandboxes sleep"
            onClick={() => openForm("Unused sandboxes", <SleepForm host={host} />)}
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
                text: aboutRemoving(host, reached.data ?? []),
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

function aboutRemoving({ machines }: HostWithDetails, reached: HostAddress[]) {
  const names = machines.map(({ name }) => name).join(", ")
  const models = reached.flatMap(({ models }) => models).join(", ")
  const parts = [
    names && `This also removes ${names} and all sandboxes there.`,
    reached.length > 0 && `Model servers that were added through this host go too${models && `, and nobody can use ${models} any more`}.`,
  ].filter(Boolean)
  return parts.join(" ") || "You can add it again later with a new code."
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

function SleepForm({ host }: { host: Host }) {
  const [idle, setIdle] = useState<string | number>(host.idleMinutes)
  const [most, setMost] = useState<string | number>(host.mostAwakeHours)
  const sleep = { idleMinutes: Math.round(Number(idle)), mostAwakeHours: Math.round(Number(most)) }
  const save = useChange(() => request("PATCH", `/hosts/${host.id}`, { sleep }), {
    quiet: true,
    done: () => modals.closeAll(),
  })
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        <NumberInput
          label="Minutes without use"
          description="Agents at work, commands and what someone types in a terminal count as use. So do commands that an agent waits for. Other programs in the background don't."
          value={idle}
          onChange={setIdle}
          allowDecimal={false}
          allowNegative={false}
          data-autofocus
          required
        />
        <NumberInput
          label="Hours that people can keep one running"
          description="0 means that they can't. What an agent left running on purpose, such as a development server, keeps one running for as long."
          value={most}
          onChange={setMost}
          allowDecimal={false}
          allowNegative={false}
          required
        />
        {save.error && (
          <Text size="sm" c="red" role="alert">
            {save.error.message}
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

/** How well it protects the host. */
const aboutBackend = ({ name, label, containers }: Backend) =>
  name === DIRECT
    ? "Programs run in accounts on the host itself. Containers and virtual machines both protect it better."
    : containers
    ? `${label} makes containers, which share the host's Linux. Virtual machines protect the host better from project code.`
    : `${label} makes virtual machines. Each has a Linux of its own, which protects the host better than containers do.`

function SandboxForm({ path, machine }: { path: string; machine: MachineSettings }) {
  const offered = machine.host.backends.filter(({ systems }) => systems.includes(machine.system))
  // Nobody should get the least safe one without choosing it.
  const safer = offered.filter(({ name }) => name !== DIRECT)
  const first = safer.find(({ problem }) => !problem) ?? safer[0]
  const [backend, setBackend] = useState(machine.backend ?? first?.name ?? "off")
  const [setup, setSetup] = useState<Image>(imageOf(machine))
  const { image } = setup
  const chosen = offered.find(({ name }) => name === backend)
  const isCurrent = backend === machine.backend
  // What the machine uses now can stay, even if the host doesn't have it any more.
  const ready = chosen?.images ?? []
  const images = ready.length > 0 && isCurrent ? [...new Set([machine.image, ...ready])] : ready
  const direct = backend === DIRECT
  const isOff = direct && !machine.host.direct
  const canChoose = (!chosen?.problem && !isOff) || isCurrent
  const [cpu, setCpu] = useState<string | number>(machine.cpuMillis / 1000)
  const [memory, setMemory] = useState<string | number>(machine.memoryMb / 1024)
  const save = useChange(
    () =>
      request("PATCH", path, {
        sandboxes: {
          backend: backend === "off" ? null : backend,
          image: direct ? "" : images.length === 0 || images.includes(image) ? image.trim() : images[0],
          // Only containers have one, and it stays while sandboxes are off.
          ...(chosen?.containers && { script: setup.script }),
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
            machine.host.backends.length === 0
              ? "Connect this host first, to find out what it can use."
              : offered.length === 0
                ? "This host can't make sandboxes for this machine's system yet."
                : chosen && aboutBackend(chosen)
          }
          allowDeselect={false}
        />
        {isOff && !chosen?.problem && <DirectIsOff host={machine.host} />}
        {chosen?.problem && (
          <Alert color="yellow" title={`${chosen.label} can't be used on this host yet`}>
            {chosen.problem}
          </Alert>
        )}
        {chosen?.warning && !chosen.problem && (
          <Alert color="yellow" title={chosen.name === DIRECT ? undefined : `This host can't fully confine ${chosen.label}`}>
            {chosen.warning}
          </Alert>
        )}
        {chosen?.deviceProblem && !chosen.problem && (
          <Alert color="yellow" title="Some programs can't connect">
            {chosen.deviceProblem}
          </Alert>
        )}
        {backend !== "off" && canChoose && (
          <>
            {direct ? null : images.length > 0 ? (
              <Select
                label="Image"
                description="What is ready on the host"
                data={images}
                value={images.includes(image) ? image : images[0]}
                onChange={(value) => setSetup({ ...setup, image: value ?? "" })}
                allowDeselect={false}
              />
            ) : (
              <ImageFields machine={machine} value={setup} change={setSetup} />
            )}
            {!direct && images.length > 0 && (
              <Text size="sm" c="dimmed">
                Only containers can have a script that adds tools to their image.
              </Text>
            )}
            <Group grow align="start">
              <CoresInput label="CPU for each" value={cpu} onChange={setCpu} min={0.1} step={1} required />
              <NumberInput
                label="Memory for each"
                suffix=" GB"
                value={memory}
                onChange={setMemory}
                description={chosen?.leastMemoryMb ? `At least ${bytes(chosen.leastMemoryMb * 1024 ** 2)}` : undefined}
                inputWrapperOrder={["label", "input", "description", "error"]}
                min={(chosen?.leastMemoryMb ?? 0) / 1024}
                step={1}
                required
              />
            </Group>
          </>
        )}
        <Text size="sm" c="dimmed">
          {chosen?.containers ? "New sandboxes wait until the image is ready. Existing ones keep their image and settings until someone resets them." : "Existing sandboxes keep their settings."}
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

/** Why this machine's sandboxes can't have the normal network, if so. */
function whyNotNormal({ host, backend, image }: MachineSettings) {
  if (host.tellsNetworks === false) return "This host needs an update first. Its worker is too old for this."
  const used = host.backends.find(({ name }) => name === backend)
  if (!used) return
  if (!used.networks.includes("normal"))
    return used.normalNetworkProblem || `This host can't give sandboxes the normal network with ${used.label}.`
  if (used.proxyOnlyImages.includes(image))
    return `The image ${image} is too old for this. Prepare it again on the host with swarm-worker prepare-image.`
}

function NetworkForm({ path, machine }: { path: string; machine: MachineSettings }) {
  const [network, setNetwork] = useState<string | null>(machine.network)
  const [access, setAccess] = useState(machine.publicInternet ? "public" : "approved")
  const [list, setList] = useState(machine.destinations.join("\n"))
  const whyNot = whyNotNormal(machine)
  const direct = machine.backend === DIRECT
  const warning = machine.host.backends.find(({ name }) => name === machine.backend)?.normalNetworkWarning
  const save = useChange(
    () =>
      request("PATCH", path, {
        network:
          network === "normal"
            ? { network }
            : { network, publicInternet: access === "public", destinations: list.split(/[\s,]+/) },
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
        <Radio.Group label="How sandboxes connect" value={network} onChange={setNetwork}>
          <Stack gap="xs" mt="xs">
            <Radio
              value="normal"
              label={NETWORKS.normal}
              description={whyNot ?? "Most things work without extra settings."}
              disabled={Boolean(whyNot) && machine.network !== "normal"}
            />
            <Radio
              value="proxy"
              label={NETWORKS.proxy}
              description={
                direct
                  ? "Sandboxes directly on the host can't have this."
                  : "Only to sites you approve or the public internet, never to your home network or the host. Most tools work without extra settings."
              }
              disabled={direct && machine.network !== "proxy"}
            />
          </Stack>
        </Radio.Group>
        {network === "normal" && machine.network !== "normal" && (
          <Alert color="yellow" title="This opens your home network">
            Project code can then reach other devices at home, such as your router and network drives, and services on
            the host. Choose this only for people and projects you trust.{warning && ` ${warning}`}
          </Alert>
        )}
        {network === "normal" && machine.network === "proxy" && (
          <Text size="sm" c="dimmed">
            Running sandboxes follow the next time they start.
          </Text>
        )}
        {network === "proxy" && (
          <>
            {machine.network === "normal" && (
              <Alert color="yellow" title="This interrupts work">
                Running sandboxes restart now, which ends what runs in them. Their files stay.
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
                description="One per line, such as example.com, *.example.com or example.com:8443. Without a port, 80 and 443 are allowed. Git over SSH needs port 22, such as github.com:22."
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
            {machine.network === "proxy" && (
              <Text size="sm" c="dimmed">
                This also applies to running sandboxes, for new connections.
              </Text>
            )}
            <Text size="sm" c="dimmed">
              This doesn't stop agents from sending what they read to the AI service that their owner chose. They reach it
              from outside of the sandbox.
            </Text>
          </>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending} disabled={!network}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

function aboutNetwork({ host, backend, network, publicInternet, destinations, stillNormal, unknownNetworks }: MachineSettings) {
  if (!network) return "Nothing can run here until you choose how sandboxes connect."
  if (network === "normal" && backend === DIRECT)
    return `${NETWORKS.normal}. Sandboxes connect like any program on the host. Those programs can also connect to what sandboxes start on localhost.`
  if (network === "normal")
    return [
      `${NETWORKS.normal}. Sandboxes connect like any program on the host, but containers and virtual machines are kept apart from each other.`,
      host.direct && "Sandboxes directly on this host can connect to containers.",
    ]
      .filter(Boolean)
      .join(" ")
  const count = destinations.length
  const start = stillNormal
    ? "Still changing to the proxy. After that, sandboxes"
    : unknownNetworks
      ? "Through the proxy, but the host hasn't confirmed that. Once it has, sandboxes"
      : `${NETWORKS.proxy}. Sandboxes`
  if (publicInternet) return `${start} can connect anywhere on the public internet.`
  if (count === 0) return `${start} can't connect anywhere. Agents still send what they read to their AI service.`
  return `${start} can only connect to ${count} approved ${count === 1 ? "destination" : "destinations"}.`
}

const PACKAGES = [
  { value: "auto", label: "Automatic" },
  { value: "on", label: "On" },
  { value: "off", label: "Off" },
]

function aboutPackages(root: RootChoice, backend: Backend, isStuck: boolean) {
  const none = "They only have the system packages that the image has."
  if (root === "off") return `Agents aren't root in their containers. ${none}`
  if (isStuck) return `Agents aren't root in their containers, because this host can't do that yet. ${none}`
  if (root === "auto" && backend.rootWarning)
    return `Agents aren't root in their containers, because this host's ${backend.label} isn't safe enough for that. ${none}`
  return `Agents are root in their containers, so they can install system packages. A mistake in Linux or ${backend.label} can then reach further. For people who don't trust each other, use virtual machines.`
}

/** Whether agents may install system packages. Only containers have the choice. */
function SystemPackages({ machine, path }: { machine: MachineSettings; path: string }) {
  const { host, root, stillRoot, notRootYet, noRootByImage } = machine
  const change = useChange((root: RootChoice) => request("PATCH", path, { root }))
  const backend = host.backends.find(({ name }) => name === machine.backend)
  // Containers from before a machine changed to something else keep it too.
  const still = stillRoot > 0 && (
    <Alert color="yellow" mb="sm">
      {stillRoot === 1
        ? "Agents are still root in 1 sandbox, until its owner resets it."
        : `Agents are still root in ${stillRoot} sandboxes, until their owners reset them.`}
    </Alert>
  )
  if (!backend?.containers) return still
  const { rootProblem, rootWarning, label } = backend
  const isStuck = host.tellsRoot === false || rootProblem !== ""
  const choose = (root: RootChoice) => {
    if (root !== "on" || !rootWarning) return change.mutate(root)
    confirm({ title: "Let agents be root anyway?", text: rootWarning, action: "Turn on anyway", run: () => change.mutate(root) })
  }
  return (
    <>
      <Divider />
      <Setting title="System packages" about={aboutPackages(root, backend, isStuck)}>
        <Select
          aria-label="System packages"
          w={140}
          data={PACKAGES}
          value={root}
          disabled={change.isPending}
          onChange={(value) => choose(value as RootChoice)}
          allowDeselect={false}
        />
      </Setting>
      {root !== "off" && rootProblem && (
        <Alert color="yellow" mb="sm">
          {rootProblem}
        </Alert>
      )}
      {root !== "off" && rootWarning && !isStuck && (
        <Alert color="yellow" mb="sm">
          {rootWarning}
          {root === "auto" && " To let agents be root anyway, choose On."}
        </Alert>
      )}
      {root !== "off" && host.tellsRoot === false && (
        <Alert color="yellow" mb="sm">
          This host needs an update first. Its worker is too old for this, so agents aren't root in any sandbox here yet.
        </Alert>
      )}
      {still}
      {notRootYet > 0 && (
        <Text size="sm" c="dimmed" pb="sm">
          {notRootYet === 1
            ? "Agents aren't root in 1 sandbox from before. That changes once its owner resets it, which deletes everything in it."
            : `Agents aren't root in ${notRootYet} sandboxes from before. That changes once their owners reset them, which deletes everything in them.`}
        </Text>
      )}
      {noRootByImage > 0 && (
        <Text size="sm" c="dimmed" pb="sm">
          Agents aren't root in {noRootByImage === 1 ? "1 sandbox" : `${noRootByImage} sandboxes`}, because the image has USER in
          its Dockerfile. That needs a newer {label} on this host, or an image without it.
        </Text>
      )}
    </>
  )
}

/** Until nothing has the normal network any more, as far as anyone can know. */
function StillNormal({ machine: { host, stillNormal } }: { machine: MachineSettings }) {
  if (stillNormal === 0) return null
  if (host.online)
    return (
      <Alert color="yellow" mb="sm">
        {stillNormal === 1 ? "1 sandbox still has the normal network." : `${stillNormal} sandboxes still have the normal network.`}{" "}
        Nothing new starts there, but what already runs can connect until the host has stopped it. If this takes more than a few
        minutes, restart the host's computer.
      </Alert>
    )
  const until = host.mayWorkUntil
  if (!until)
    return <Alert color="yellow" mb="sm">The host is offline. Whether its sandboxes have stopped only shows once it is back.</Alert>
  return (
    <Alert color="yellow" mb="sm">
      The host is offline. Its sandboxes should {new Date(until) < new Date() ? "have stopped" : "stop"} by{" "}
      <When at={until} />, but that only shows once it is back.
    </Alert>
  )
}

/** While the host can't say what its sandboxes have, or hasn't yet. */
function UnknownNetworks({ machine: { host, network, unknownNetworks: count } }: { machine: MachineSettings }) {
  const isOld = host.tellsNetworks === false
  if (isOld && network === "normal")
    return (
      <Alert color="yellow" mb="sm">
        Nothing runs here, because the worker on this host is too old for the normal network. Update the worker. Sandboxes
        that ran before then start again.
      </Alert>
    )
  if (count === 0) return null
  const connect = count === 1 ? "1 sandbox connects" : `${count} sandboxes connect`
  if (isOld)
    return (
      <Alert color="yellow" mb="sm">
        The worker on this host is too old to say how {connect}. Update the worker to be sure. Until then, those that had the
        normal network last don't run.
      </Alert>
    )
  return (
    <Alert color="yellow" mb="sm">
      The host hasn't said how {connect} since the server was restored from a backup.
      {!host.online && " That shows once it is back."}
    </Alert>
  )
}

function MachineDetails({ machine }: { machine: MachineSettings }) {
  const { host } = machine
  const path = `/hosts/${host.id}/machines/${machine.id}`
  const navigate = useNavigate()
  const people = useApi<Person[]>("/people")
  const groups = useApi<PeopleGroup[]>("/groups")
  const text = useApi<AgentText>(`${path}/agent-text`)
  const change = useChange((change: { draining?: boolean; mayWorkWithoutAsking?: boolean }) => request("PATCH", path, change))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate(`/hosts/${host.id}`) })
  const choices = [
    ...(people.data ?? []).map(({ id, username }) => ({ holder: `person-${id}`, name: username })),
    ...(groups.data ?? []).map(({ id, name }) => ({ holder: `group-${id}`, name })),
  ]

  // Until both are chosen, nothing else here matters.
  const isReady = Boolean(machine.backend && machine.network)
  const isUnlimited = machine.backend === DIRECT && machine.system === "macos"
  const settings = (
    <Section title="Settings">
      <Setting
        title="Sandboxes"
        about={
          machine.backend
            ? `${[backendLabel(machine), machine.image].filter(Boolean).join(", ")}. Each ${isUnlimited ? "counts as" : "can use"} ${cores(machine.cpuMillis / 1000)} and ${machine.memoryMb / 1024} GB of memory${isUnlimited ? ", but macOS doesn't limit it to that" : ""}.`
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
      {machine.backend === DIRECT && !host.direct && <DirectIsOff host={host} />}
      <ImageSetup machine={machine} path={path} />
      <SystemPackages machine={machine} path={path} />
      <Divider />
      <Setting title="Network" about={aboutNetwork(machine)}>
        <Button
          size="xs"
          variant={machine.network ? "default" : "filled"}
          aria-label={`${machine.network ? "Change" : "Choose"} network`}
          onClick={() => openForm("Network", <NetworkForm path={path} machine={machine} />)}
        >
          {machine.network ? "Change" : "Choose"}
        </Button>
      </Setting>
      <StillNormal machine={machine} />
      <UnknownNetworks machine={machine} />
      <Divider />
      <Setting title="What agents are told" about={aboutText(text.data)}>
        <Button size="xs" variant="default" component={Link} to={`${path}/agent-text`} aria-label="Show what agents are told">
          Show
        </Button>
      </Setting>
      <Divider />
      <Setting
        title="Let agents work without asking"
        about="People decide this for their own sessions. If you turn it off, all agents here ask before each command, also those at work."
      >
        <Switch
          aria-label="Let agents work without asking"
          checked={machine.mayWorkWithoutAsking}
          disabled={change.isPending}
          onChange={(event) => change.mutate({ mayWorkWithoutAsking: event.currentTarget.checked })}
        />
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
                host={host}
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
        change={(draining) => change.mutate({ draining })}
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
  )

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

      {!isReady && settings}

      {machine.usage && host.usage && <MachineResources usage={machine.usage} host={host.usage} />}

      <Capacity
        limits={machine}
        shares={machine}
        taken={machine.taken}
        path={path}
        about="How much sandboxes on this machine may take. Running ones count with everything they may use."
      />

      <People people={machine.people} shares={machine} path={path} />

      <WhoCanUse
        path={path}
        about="Being an administrator doesn't give access by itself. When someone loses access, their sandboxes here stop."
        access={machine.access}
        choices={choices}
      />

      {isReady && settings}
    </Page>
  )
}
