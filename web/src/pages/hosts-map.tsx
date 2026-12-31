import { Anchor, Badge, Box, type BoxProps, Button, Flex, Group, Loader, Paper, Stack, Text } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import { IconChevronDown, IconChevronRight } from "@tabler/icons-react"
import { Children, isValidElement, type ReactNode } from "react"
import { Link } from "react-router"

import { DIRECT, type HostWithMachines, type MachineSettings, type MachineSetup, useApi } from "../api"
import { Gauge } from "../parts"
import { Draining, fullestDisk, HostStatus } from "./host-status"

/** How many people a machine shows at first. */
const FEW = 8
/** How wide their boxes are. */
const PERSON = 176

/** From this width on, all four columns fit beside each other. Below, everything is indented instead. */
const WIDE = "lg"
/** In pixels: above and below each box, how far down lines meet it, and how long they are. */
const GAP = 6
const JOIN = 22
const REACH = 18
const LINE = "2px solid light-dark(var(--mantine-color-gray-4), var(--mantine-color-dark-3))"

/** The server, its hosts, their machines, and who can use them. */
export const HostsMap = ({ hosts }: { hosts: HostWithMachines[] }) => (
  <Entry>
    <Card w={140} color="indigo">
      <Text fw={600}>Swarm server</Text>
      <Dimmed>
        {hosts.filter(({ online }) => online).length} of {hosts.length} {hosts.length === 1 ? "host" : "hosts"} online
      </Dimmed>
    </Card>
    <Next label="Hosts">
      {hosts.map((host) => (
        <HostEntry key={host.id} host={host} />
      ))}
    </Next>
  </Entry>
)

/** A box, and beside or below it what its lines lead to. */
const Entry = ({ children }: { children: ReactNode }) => (
  <Flex direction={{ base: "column", [WIDE]: "row" }} align={{ base: "stretch", [WIDE]: "flex-start" }}>
    {children}
  </Flex>
)

const Line = (props: BoxProps) => <Box pos="absolute" left={0} aria-hidden {...props} />
const Across = (props: BoxProps) => <Line top={GAP + JOIN} w={REACH} style={{ borderTop: LINE }} {...props} />

/** What the lines of a box lead to. The first box is as high up as the one before. */
const Next = ({ label, children }: { label: string; children: ReactNode }) => {
  const all = Children.toArray(children)
  return (
    <Box pos="relative" miw={0} mt={{ base: 0, [WIDE]: -GAP }} ml={{ base: 14, [WIDE]: 0 }} pl={{ base: 0, [WIDE]: REACH }}>
      <Across visibleFrom={WIDE} />
      {/* Safari only calls it a list with the role, because it has no bullets. */}
      <Box component="ul" role="list" aria-label={label} m={0} p={0} style={{ listStyle: "none" }}>
        {all.map((child, index) => {
          const isLast = index === all.length - 1
          return (
            <Box component="li" key={isValidElement(child) ? child.key : index} pos="relative" py={GAP} pl={REACH}>
              <Line
                top={{ base: 0, [WIDE]: index === 0 ? GAP + JOIN : 0 }}
                bottom={isLast ? undefined : 0}
                h={isLast ? { base: GAP + JOIN, [WIDE]: index === 0 ? 0 : GAP + JOIN } : undefined}
                style={{ borderLeft: LINE }}
              />
              <Across />
              {child}
            </Box>
          )
        })}
      </Box>
    </Box>
  )
}

/** Its left side has the color of a state. */
const Card = ({ w, color, children }: { w: number; color?: string; children: ReactNode }) => (
  <Paper
    withBorder
    w={{ base: "100%", [WIDE]: w }}
    maw={420}
    px={12}
    py={10}
    bg="var(--mantine-color-default)"
    style={{ flex: "none", borderLeft: `4px solid var(--mantine-color-${color ? `${color}-6` : "default-border"})` }}
  >
    {children}
  </Paper>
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
    <Entry>
      <Card w={250} color={colorOf(host)}>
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
      </Card>
      {host.machines.length > 0 && (
        <Next label={`Machines on ${host.name}`}>
          {host.machines.map((machine) => (
            <MachineEntry key={machine.id} host={host} machine={machine} />
          ))}
        </Next>
      )}
    </Entry>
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
    <Entry>
      <Card w={210} color={color}>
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
      </Card>
      {open && <PeopleOn machine={machine.name} path={path} />}
    </Entry>
  )
}

/**
 * Only asks for them once someone wants to see them. It says nothing about what they have there, because someone who
 * watches this page would then learn when they work. See ADR 0028.
 */
function PeopleOn({ machine, path }: { machine: string; path: string }) {
  const { data, error } = useApi<MachineSettings>(path)
  const [all, { open }] = useDisclosure()
  const label = `People on ${machine}`
  if (!data)
    return (
      <Next label={label}>
        <Card w={PERSON}>{error ? <Text size="sm">{error.message}</Text> : <Loader size="xs" aria-label="Loading" />}</Card>
      </Next>
    )
  // The server sorts them by name.
  const { people } = data
  const shown = all ? people : people.slice(0, FEW)
  return (
    <Next label={label}>
      {shown.map(({ id, username, bot, access }) => (
        <Card key={id} w={PERSON}>
          <Anchor component={Link} to={bot ? "/slack-bot" : `/people/${id}`} size="sm" style={{ overflowWrap: "anywhere" }}>
            {username}
          </Anchor>
          {!access && <Dimmed>No access</Dimmed>}
        </Card>
      ))}
      {people.length === 0 && (
        <Card w={PERSON}>
          <Dimmed>Nobody can use it yet</Dimmed>
        </Card>
      )}
      {shown.length < people.length && (
        <Button size="xs" variant="default" mt={7} onClick={open}>
          Show {people.length - shown.length} more
        </Button>
      )}
    </Next>
  )
}
