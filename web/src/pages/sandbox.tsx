import {
  Alert,
  Badge,
  Box,
  Button,
  Code,
  Group,
  Loader,
  Menu,
  Paper,
  Popover,
  ScrollArea,
  Stack,
  Table,
  Text,
  TextInput,
} from "@mantine/core"
import { type ReactNode, useEffect, useRef, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import { type GitConnection, type Machine, request, type Sandbox, useApi, useChange } from "../api"
import { type Command, MOST_AT_ONCE, useCommands } from "../commands"
import { filesPage } from "../files"
import { ABOUT_DIRECT, GH_NEEDS, mayReach, NETWORKS } from "../network"
import { bytes, cores, Facts, Gauge, List, Loaded, Page, Section, When } from "../parts"
import { GitSwitch, nameOf, usable, whatItReaches } from "./git"
import { Ports } from "./ports"
import { SharedPorts, useSharing } from "./shared-previews"
import { askToDelete, ResetButton, RunButton, SandboxState, sleeps } from "./sandboxes"
import { terminalsPath } from "./terminals"

export function SandboxPage() {
  const id = useParams().id ?? ""
  const sandbox = useApi<Sandbox>(`/sandboxes/${id}`, 2)
  return <Loaded query={sandbox}>{(sandbox) => <Details key={sandbox.id} sandbox={sandbox} />}</Loaded>
}

function Details({ sandbox }: { sandbox: Sandbox }) {
  const navigate = useNavigate()
  // Missing if they lost access to it, which still lets them stop and delete this.
  const machine = useApi<Machine>(`/machines/${sandbox.machineId}`).data
  // Those that they have finished connecting.
  const connections = usable(useApi<GitConnection[]>("/git-connections", 10).data)
  const path = `/sandboxes/${sandbox.id}`
  const away = () => navigate(machine ? `/machines/${machine.id}` : "/")
  const remove = useChange(() => request("DELETE", path), { done: away })
  const sharing = useSharing(sandbox.id)
  const { usage } = sandbox
  const running = sandbox.state === "running" && machine?.state !== "offline"
  // Commands and terminals wake it up.
  const wakes = sleeps(sandbox) && machine?.state !== "offline"
  const awake = sandbox.sleeps ?? sandbox.makesRoom
  return (
    <Page
      title={sandbox.name}
      up={[
        { to: "/", label: "Your machines" },
        ...(machine ? [{ to: `/machines/${machine.id}`, label: machine.name }] : []),
      ]}
      action={
        sandbox.state !== "deleting" && (
          <Group gap="xs">
            <Button size="xs" variant="default" component={Link} to={filesPage(sandbox.id)}>
              Files
            </Button>
            {(running || wakes) && (
              <Button size="xs" variant="default" component={Link} to={terminalsPath(sandbox.id)}>
                Open a terminal
              </Button>
            )}
            <RunButton sandbox={sandbox} machine={machine} />
            {sandbox.personal && machine && (
              <ResetButton sandbox={sandbox} machine={machine} done={(id) => navigate(`/sandboxes/${id}`)} />
            )}
            <Button
              size="xs"
              color="red"
              variant="light"
              onClick={() => askToDelete(sandbox, machine, () => remove.mutate(), away)}
            >
              Delete
            </Button>
          </Group>
        )
      }
    >
      <Facts
        facts={[
          ["Status", <SandboxState sandbox={sandbox} offline={machine?.state === "offline"} />],
          sandbox.direct
            ? ["Runs", ABOUT_DIRECT]
            : ["Image", sandbox.earlierSetup ? `${sandbox.image}, with earlier tools. ${EARLIER_TOOLS}` : sandbox.image],
          ...(machine ? [["Network", <Network sandbox={sandbox} machine={machine} />] satisfies [string, ReactNode]] : []),
          ...(sandbox.root !== null && !sandbox.direct ? [["System packages", aboutPackages(sandbox)] satisfies [string, ReactNode]] : []),
          ...connections.map((connection) => {
            const name = nameOf(connection, connections)
            return [name, <Git connection={connection} name={name} sandbox={sandbox} machine={machine} />] satisfies [string, ReactNode]
          }),
          ...(awake ? [["Without use", <Sleep sandbox={sandbox} times={awake} />] satisfies [string, ReactNode]] : []),
          ["Created", <When at={sandbox.createdAt} />],
        ]}
      />
      <Terminal sandbox={sandbox} running={running || wakes} />
      {running && <Ports sandbox={sandbox} sharing={sharing} />}
      <SharedPorts sharing={sharing} />
      {sharing.dialog}
      <Refused sandbox={sandbox} />
      {running && usage && (
        <Section title="Resources" about="What it uses, out of what it may use.">
          <Stack>
            <Gauge
              label="CPU"
              used={usage.cpuMillis}
              total={sandbox.cpuMillis}
              about={`${(usage.cpuMillis / 1000).toFixed(1)} of ${cores(sandbox.cpuMillis / 1000)}`}
            />
            <Gauge label="Memory" used={usage.memoryBytes} total={sandbox.memoryMb * 1024 ** 2} />
            {usage.diskBytes !== null && (
              <Group justify="space-between">
                <Text size="sm" fw={500}>
                  Disk
                </Text>
                <Text size="sm" c="dimmed">
                  {bytes(usage.diskBytes)}{!sandbox.direct && " besides its image"}
                </Text>
              </Group>
            )}
          </Stack>
        </Section>
      )}
    </Page>
  )
}

/** Its owner may miss what an administrator just added. */
const EARLIER_TOOLS =
  "The script that adds them had failed when this sandbox was made. Once an administrator has fixed it, a reset gives you the new ones."

const aboutPackages = ({ root, rootProblem, resetChangesRoot }: Sandbox) =>
  root
    ? `Agents can install them. They stay until you reset it.${resetChangesRoot ? " After that, agents can't install any." : ""}`
    : `Only those of its image. ${resetChangesRoot ? "Agents can install more after you reset it." : `Agents can't install more. ${rootProblem}`}`.trim()

/** For how many hours people can keep a sandbox running, as far as an administrator lets them. */
const HOURS = [1, 4, 8, 24, 72, 168]

/** In the largest unit that it fills. */
function long(minutes: number) {
  const [count, unit] =
    minutes % 1440 === 0 ? [minutes / 1440, "day"] : minutes % 60 === 0 ? [minutes / 60, "hour"] : [minutes, "minute"]
  return `${count} ${unit}${count === 1 ? "" : "s"}`
}

function Sleep({ sandbox, times }: { sandbox: Sandbox; times: NonNullable<Sandbox["makesRoom"]> }) {
  const keep = useChange((hours: number) => request("PATCH", `/sandboxes/${sandbox.id}`, { keepRunningHours: hours }))
  const { mostAwakeHours, awakeUntil } = times
  const choices = [...new Set([...HOURS.filter((hours) => hours < mostAwakeHours), mostAwakeHours])].filter(Boolean)
  const runs = ["starting", "waking", "running"].includes(sandbox.state)
  return (
    <Group gap="sm">
      <Text size="sm">
        {awakeUntil ? (
          <>
            Keeps running until <When at={awakeUntil} />
          </>
        ) : (
          `${
            sandbox.sleeps
              ? `Goes to sleep after ${long(sandbox.sleeps.idleMinutes)}, or after 2 minutes if another session of yours needs its place.`
              : "Goes to sleep only if another session of yours needs its place, after 2 minutes."
          } That ends what runs in it, but its files stay.`
        )}
      </Text>
      {runs && awakeUntil && (
        <Button size="compact-xs" variant="default" loading={keep.isPending} onClick={() => keep.mutate(0)}>
          Let it sleep
        </Button>
      )}
      {runs && !awakeUntil && choices.length > 0 && (
        <Menu position="bottom-start" withArrow shadow="md">
          <Menu.Target>
            <Button size="compact-xs" variant="default" loading={keep.isPending}>
              Keep running
            </Button>
          </Menu.Target>
          <Menu.Dropdown>
            {choices.map((hours) => (
              <Menu.Item key={hours} onClick={() => keep.mutate(hours)}>
                For {long(hours * 60)}
              </Menu.Item>
            ))}
          </Menu.Dropdown>
        </Menu>
      )}
    </Group>
  )
}

function Git(props: { connection: GitConnection; name: string; sandbox: Sandbox; machine?: Machine }) {
  const { connection, name, sandbox, machine } = props
  const allowed = connection.sandboxes.some(({ id, allowed }) => id === sandbox.id && allowed)
  return (
    <Stack gap={4}>
      <Group gap="sm" wrap="nowrap">
        <GitSwitch
          connection={connection.id}
          sandbox={sandbox.id}
          allowed={allowed}
          label={`Let this sandbox use ${name}`}
        />
        <Text size="sm">
          {allowed ? `Any code in here can use ${whatItReaches(connection)}.` : "Off"}
        </Text>
      </Group>
      {allowed && machine && !mayReach(sandbox, machine, GH_NEEDS) && (
        <Text size="sm" role="note">
          <b>gh</b> doesn't work here, because sandboxes on this machine may not connect to {GH_NEEDS}. Ask an administrator to add
          it to the machine's approved destinations.
        </Text>
      )}
    </Stack>
  )
}

/** What it really has, which can still be another one than its machine. */
function Network({ sandbox, machine }: { sandbox: Sandbox; machine: Machine }) {
  const { network, publicInternet, destinations } = { ...machine, network: sandbox.network ?? machine.network }
  if (sandbox.network === "proxy" && sandbox.machineNetwork === "normal")
    return "Still through the proxy. Stop and start it to use the normal network."
  if (sandbox.network === "normal" && sandbox.machineNetwork !== "normal")
    return machine.state === "offline" ? NETWORKS.normal : "Still has the normal network and is being stopped."
  if (!network) return "Not chosen yet"
  if (network === "normal") return NETWORKS.normal
  if (publicInternet) return `${NETWORKS.proxy}, to the public internet`
  if (destinations.length === 0) return `${NETWORKS.proxy}, without any destinations`
  return (
    <Group gap="xs">
      {NETWORKS.proxy}, only to approved destinations
      <Popover width={280} position="bottom-start" withArrow shadow="md">
        <Popover.Target>
          <Button size="compact-xs" variant="default">
            Show
          </Button>
        </Popover.Target>
        <Popover.Dropdown>
          <ScrollArea.Autosize mah={260}>
            {destinations.map((destination) => (
              <Text key={destination} size="xs" ff="monospace">
                {destination}
              </Text>
            ))}
          </ScrollArea.Autosize>
        </Popover.Dropdown>
      </Popover>
    </Group>
  )
}

function Refused({ sandbox }: { sandbox: Sandbox }) {
  if (sandbox.refused.length === 0) return null
  return (
    <Section title="Blocked connections" about="Ask an administrator if your work needs one of these.">
      <List head={["Destination", "Why", "Times", "Last"]} minWidth={560}>
        {sandbox.refused.map(({ destination, reason, count, lastAt }) => (
          <Table.Tr key={`${destination} ${reason}`}>
            <Table.Td style={{ overflowWrap: "anywhere" }}>{destination}</Table.Td>
            <Table.Td>{reason.charAt(0).toUpperCase() + reason.slice(1)}</Table.Td>
            <Table.Td>{count}</Table.Td>
            <Table.Td>
              <When at={lastAt} />
            </Table.Td>
          </Table.Tr>
        ))}
      </List>
    </Section>
  )
}

function Terminal({ sandbox, running }: { sandbox: Sandbox; running: boolean }) {
  const { commands, run, cancel } = useCommands(sandbox.id)
  const [text, setText] = useState("")
  const busy = commands.filter((command) => !command.end).length >= MOST_AT_ONCE
  return (
    <Section title="Run a command" about={`Commands start in ${sandbox.workspace}. They stop if you leave this page.`}>
      <form
        onSubmit={(event) => {
          event.preventDefault()
          if (!text.trim() || busy) return
          run(text)
          setText("")
        }}
      >
        <Group align="start" gap="xs" wrap="nowrap">
          <TextInput
            aria-label="Command"
            placeholder={running ? "ls -la" : "The sandbox isn't running"}
            value={text}
            onChange={(event) => setText(event.currentTarget.value)}
            disabled={!running}
            description={busy ? `${MOST_AT_ONCE} commands are running. Wait for one or cancel it.` : undefined}
            inputWrapperOrder={["input", "description"]}
            styles={{ root: { flex: 1 }, input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
            autoCapitalize="none"
            autoCorrect="off"
            autoComplete="off"
            spellCheck={false}
          />
          <Button type="submit" disabled={!running || busy || !text.trim()}>
            Run
          </Button>
        </Group>
      </form>
      {commands.length > 0 && (
        <Stack mt="md" gap="sm">
          {commands.map((command) => (
            <Ran key={command.id} command={command} cancel={() => cancel(command.id)} />
          ))}
        </Stack>
      )}
    </Section>
  )
}

function Ran({ command, cancel }: { command: Command; cancel: () => void }) {
  const { end, output } = command
  const view = useRef<HTMLDivElement>(null)
  const atEnd = useRef(true)
  // Follow the output, unless the person scrolled up to read.
  useEffect(() => {
    if (atEnd.current && view.current) view.current.scrollTop = view.current.scrollHeight
  }, [output])
  return (
    <Paper withBorder component="article" aria-label={command.text}>
      <Group justify="space-between" wrap="nowrap" px="sm" py={8} gap="sm">
        <Code bg="transparent" p={0} fz="sm" style={{ overflowWrap: "anywhere", whiteSpace: "pre-wrap" }}>
          {command.text}
        </Code>
        <Group gap="xs" wrap="nowrap">
          <End end={end} />
          {!end && (
            <Button size="compact-xs" variant="default" onClick={cancel}>
              Cancel
            </Button>
          )}
        </Group>
      </Group>
      {output.length > 0 && (
        <ScrollArea.Autosize
          mah={360}
          viewportRef={view}
          viewportProps={{ tabIndex: 0, "aria-label": "Output" }}
          onScrollPositionChange={({ y }) => {
            const box = view.current
            if (box) atEnd.current = box.scrollHeight - box.clientHeight - y < 24
          }}
          style={{ borderTop: "1px solid var(--mantine-color-default-border)" }}
        >
          <Box component="pre" ff="monospace" m={0} px="sm" py="xs" fz="xs" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
            {command.cut && (
              <Text span inherit c="dimmed">
                {"Earlier output isn't shown.\n"}
              </Text>
            )}
            {output.map(({ text, error }, index) => (
              <Text span inherit key={index} c={error ? "var(--mantine-color-red-text)" : undefined}>
                {text}
              </Text>
            ))}
          </Box>
        </ScrollArea.Autosize>
      )}
      {typeof end === "object" && "problem" in end && (
        <Alert color="red" radius={0} role="alert">
          {end.problem}
        </Alert>
      )}
    </Paper>
  )
}

function End({ end }: Pick<Command, "end">) {
  if (!end) return <Loader size="xs" aria-label="Running" />
  if (end === "canceled")
    return (
      <Badge variant="light" color="gray">
        Canceled
      </Badge>
    )
  if ("problem" in end)
    return (
      <Badge variant="light" color="red">
        Stopped
      </Badge>
    )
  return (
    <Badge variant="light" color={end.exit === 0 ? "green" : "red"}>
      {end.exit === 0 ? "Done" : `Exit code ${end.exit}`}
    </Badge>
  )
}
