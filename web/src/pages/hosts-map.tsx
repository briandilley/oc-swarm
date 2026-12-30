import { Anchor, Badge, Button, Group, Loader, Stack, Text } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import { IconChevronDown, IconChevronRight } from "@tabler/icons-react"
import type { CSSProperties, ReactNode } from "react"
import { Link } from "react-router"

import { DIRECT, type HostWithMachines, type MachineSettings, type MachineSetup, type PersonOn, useApi } from "../api"
import { Gauge } from "../parts"
import { Draining, fullestDisk, HostStatus } from "./host-status"
import styles from "./hosts-map.module.css"

/** How many people a machine shows at first. */
const FEW = 8

/** The server, its hosts, their machines, and who has sandboxes there. */
export const HostsMap = ({ hosts }: { hosts: HostWithMachines[] }) => (
  <div className={styles.map}>
    <div className={styles.entry}>
      <Box className={styles.root} color="indigo">
        <Text fw={600}>Swarm server</Text>
        <Dimmed>
          {hosts.filter(({ online }) => online).length} of {hosts.length} {hosts.length === 1 ? "host" : "hosts"} online
        </Dimmed>
      </Box>
      <Next label="Hosts">
        {hosts.map((host) => (
          <HostEntry key={host.id} host={host} />
        ))}
      </Next>
    </div>
  </div>
)

/** What the lines of a box lead to. */
const Next = ({ label, children }: { label: string; children: ReactNode }) => (
  // Safari only calls it a list with the role, because it has no bullets.
  <ul className={styles.next} role="list" aria-label={label}>
    {children}
  </ul>
)

const Box = ({ color, className = "", children }: { color?: string; className?: string | undefined; children: ReactNode }) => (
  <div className={`${styles.box} ${className}`} style={color ? ({ "--state": `var(--mantine-color-${color}-6)` } as CSSProperties) : undefined}>
    {children}
  </div>
)

const Dimmed = ({ children }: { children: ReactNode }) => (
  <Text size="xs" c="dimmed">
    {children}
  </Text>
)

/** The same as the words beside it, for a quick look. */
const colorOf = (host: HostWithMachines) => {
  if (host.revoked && !host.online) return "red"
  if (host.needsUpdate && !host.online) return "yellow"
  if (!host.online) return "gray"
  return host.draining ? "yellow" : "green"
}

function HostEntry({ host }: { host: HostWithMachines }) {
  const { usage } = host
  const disk = fullestDisk(usage)
  return (
    <li className={styles.entry}>
      <Box className={styles.host} color={colorOf(host)}>
        <Stack gap={6}>
          <Group justify="space-between" gap={6}>
            <Anchor component={Link} to={`/hosts/${host.id}`} fw={600} style={{ overflowWrap: "anywhere" }}>
              {host.name}
            </Anchor>
            <HostStatus host={host} />
          </Group>
          {usage && (
            <Group grow gap="xs" wrap="nowrap">
              <Used label="CPU" used={usage.cpuPercent} total={100} />
              <Used label="Memory" used={usage.memoryUsedBytes} total={usage.memoryBytes} />
              {disk && <Used label="Disk" used={disk.usedBytes} total={disk.bytes} />}
            </Group>
          )}
        </Stack>
      </Box>
      {host.machines.length > 0 && (
        <Next label={`Machines on ${host.name}`}>
          {host.machines.map((machine) => (
            <MachineEntry key={machine.id} host={host} machine={machine} />
          ))}
        </Next>
      )}
    </li>
  )
}

const Used = (props: { label: string; used: number; total: number }) => (
  <div>
    <Dimmed>{props.label}</Dimmed>
    <Gauge compact {...props} />
  </div>
)

/** Nobody knows what runs on a host that is offline. */
function sandboxes(all: number, running: number, online: boolean) {
  if (all === 0) return "No sandboxes"
  const counted = all === 1 ? "1 sandbox" : `${all} sandboxes`
  return online ? `${running} of ${counted} running` : counted
}

function MachineEntry({ host, machine }: { host: HostWithMachines; machine: MachineSetup }) {
  const [open, { toggle }] = useDisclosure()
  const path = `/hosts/${host.id}/machines/${machine.id}`
  const isSetUp = machine.backend && machine.network
  // The host turned off what its sandboxes are made with, so none can run.
  const isOff = machine.backend === DIRECT && !host.direct
  const color = !host.online ? "gray" : !isSetUp || isOff || machine.draining || host.draining ? "yellow" : "green"
  return (
    <li className={styles.entry}>
      <Box color={color}>
        <Stack gap={4} align="flex-start">
          <Anchor component={Link} to={path} fw={600} style={{ overflowWrap: "anywhere" }}>
            {machine.name}
          </Anchor>
          {!isSetUp && (
            <Badge variant="light" color="yellow">
              Not set up yet
            </Badge>
          )}
          {isSetUp && isOff && (
            <Badge variant="light" color="yellow">
              Off on this host
            </Badge>
          )}
          {machine.draining && <Draining />}
          <Dimmed>{sandboxes(machine.taken.sandboxes, machine.taken.running, host.online)}</Dimmed>
          <Button
            size="compact-xs"
            variant="subtle"
            ml={-6}
            onClick={toggle}
            aria-expanded={open}
            aria-label={`People on ${machine.name}`}
            leftSection={open ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
          >
            People
          </Button>
        </Stack>
      </Box>
      {open && <PeopleOn machine={machine.name} path={path} online={host.online} />}
    </li>
  )
}

/** Only asks for them once someone wants to see them. */
function PeopleOn({ machine, path, online }: { machine: string; path: string; online: boolean }) {
  const { data, error } = useApi<MachineSettings>(path)
  const [all, { open }] = useDisclosure()
  if (!data)
    return (
      <Next label={`People on ${machine}`}>
        <li className={styles.entry}>
          <Box className={styles.person}>{error ? <Text size="sm">{error.message}</Text> : <Loader size="xs" aria-label="Loading" />}</Box>
        </li>
      </Next>
    )
  // Whoever has the most there comes first.
  const people = [...data.people].sort((a, b) => b.takenRunning - a.takenRunning || b.takenSandboxes - a.takenSandboxes)
  const shown = all ? people : people.slice(0, FEW)
  return (
    <Next label={`People on ${machine}`}>
      {shown.map((person) => (
        <PersonEntry key={person.id} person={person} online={online} />
      ))}
      {people.length === 0 && (
        <li className={styles.entry}>
          <Box className={styles.person}>
            <Dimmed>Nobody can use it yet</Dimmed>
          </Box>
        </li>
      )}
      {shown.length < people.length && (
        <li className={styles.entry}>
          <Button size="xs" variant="default" mt={7} onClick={open}>
            Show {people.length - shown.length} more
          </Button>
        </li>
      )}
    </Next>
  )
}

const PersonEntry = ({ person, online }: { person: PersonOn; online: boolean }) => (
  <li className={styles.entry}>
    <Box className={styles.person} color={online && person.takenRunning > 0 ? "green" : "gray"}>
      <Anchor component={Link} to={`/people/${person.id}`} size="sm" style={{ overflowWrap: "anywhere" }}>
        {person.username}
      </Anchor>
      <Dimmed>
        {sandboxes(person.takenSandboxes, person.takenRunning, online)}
        {!person.access && ", no access"}
      </Dimmed>
    </Box>
  </li>
)
