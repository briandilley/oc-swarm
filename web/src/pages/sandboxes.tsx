import { Anchor, Badge, Button, Group, Loader, Table, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { Link } from "react-router"

import { client, type Machine, request, type Sandbox, useApi, useChange } from "../api"
import { bytes, confirm, Empty, Gauge, List, Loaded, NameForm, openForm, Section, When } from "../parts"

const STATES: Record<Sandbox["state"], { label: string; color: string; changing?: boolean }> = {
  starting: { label: "Starting", color: "blue", changing: true },
  running: { label: "Running", color: "green" },
  stopping: { label: "Stopping", color: "blue", changing: true },
  stopped: { label: "Stopped", color: "gray" },
  deleting: { label: "Deleting", color: "blue", changing: true },
  failed: { label: "Failed", color: "red" },
}

export function SandboxState({ sandbox, offline }: { sandbox: Sandbox; offline: boolean }) {
  const { label, color, changing } = STATES[sandbox.state]
  const why = offline ? sandbox.stoppedBecause : sandbox.problem || sandbox.stoppedBecause
  return (
    <>
      {offline ? (
        // What the host last said may no longer be true.
        <Badge variant="light" color="gray">
          {sandbox.state === "deleting" ? "Deleted once the machine is back" : "Machine offline"}
        </Badge>
      ) : (
        <Badge variant="light" color={color} leftSection={changing && <Loader size={10} color={color} />}>
          {label}
        </Badge>
      )}
      {why && (
        <Text size="sm" mt={4} maw={360}>
          {why}
        </Text>
      )}
    </>
  )
}

/** CPU and memory are shares of what the sandbox may use. */
function UsageCells({ sandbox }: { sandbox: Sandbox }) {
  const { usage, state } = sandbox
  const running = usage && state === "running"
  return (
    <>
      <Table.Td>{running && <Gauge compact label="CPU" used={usage.cpuMillis} total={sandbox.cpuMillis} />}</Table.Td>
      <Table.Td>
        {running && <Gauge compact label="Memory" used={usage.memoryBytes} total={sandbox.memoryMb * 1024 ** 2} />}
      </Table.Td>
      <Table.Td style={{ whiteSpace: "nowrap" }}>
        {typeof usage?.diskBytes === "number" && bytes(usage.diskBytes)}
      </Table.Td>
    </>
  )
}

/** The person's own sandboxes on machines they can't use any more. They can only delete these. */
export function LeftSandboxes({ machines }: { machines: Machine[] }) {
  const sandboxes = useApi<Sandbox[]>("/sandboxes")
  const left = (sandboxes.data ?? []).filter(({ machineId }) => !machines.some(({ id }) => id === machineId))
  if (left.length === 0) return null
  return (
    <Section
      title="Sandboxes you can't use now"
      about="You lost access to their machines. Their files are kept until you delete them."
    >
      <List head={["Name", "Status", "Created", ""]}>
        {left.map((sandbox) => (
          <Table.Tr key={sandbox.id}>
            <Table.Td>
              <Anchor component={Link} to={`/sandboxes/${sandbox.id}`}>
                {sandbox.name}
              </Anchor>
            </Table.Td>
            <Table.Td>
              <SandboxState sandbox={sandbox} offline={false} />
            </Table.Td>
            <Table.Td>
              <When at={sandbox.createdAt} />
            </Table.Td>
            <Table.Td>{sandbox.state !== "deleting" && <DeleteSandbox sandbox={sandbox} />}</Table.Td>
          </Table.Tr>
        ))}
      </List>
    </Section>
  )
}

function DeleteSandbox({ sandbox }: { sandbox: Sandbox }) {
  const remove = useChange(() => request("DELETE", `/sandboxes/${sandbox.id}`))
  return (
    <Button
      size="xs"
      color="red"
      variant="light"
      aria-label={`Delete ${sandbox.name}`}
      onClick={() =>
        confirm({
          title: `Delete ${sandbox.name}?`,
          text: "This also deletes all files in it.",
          action: "Delete",
          run: () => remove.mutate(),
        })
      }
    >
      Delete
    </Button>
  )
}

/** The person's own sandboxes on a machine. */
export function Sandboxes({ machine }: { machine: Machine }) {
  const path = `/machines/${machine.id}/sandboxes`
  const sandboxes = useApi<Sandbox[]>(path, 2)
  const run = useChange(({ id, running }: { id: string; running: boolean }) =>
    request("PATCH", `/sandboxes/${id}`, { running }),
  )
  const create = () =>
    openForm(
      "Create a sandbox",
      <NameForm
        label="Name"
        button="Create sandbox"
        save={async (name) => {
          await request("POST", path, { name })
          modals.closeAll()
          await client.invalidateQueries()
        }}
      />,
    )
  return (
    <Section
      title="Your sandboxes"
      about={
        machine.unavailable ??
        "A sandbox is a private place to run code. It can only connect to what this machine allows, and never reaches the machine itself, its network or anyone else's work."
      }
      action={
        <Button size="xs" onClick={create} disabled={Boolean(machine.unavailable)}>
          Create sandbox
        </Button>
      }
    >
      <Loaded query={sandboxes}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No sandboxes yet.</Empty>
          ) : (
            <List head={["Name", "Status", "CPU", "Memory", "Disk", "Created", ""]} minWidth={760}>
              {all.map((sandbox) => {
                const stopped = sandbox.state === "stopped" || sandbox.state === "failed"
                return (
                  <Table.Tr key={sandbox.id}>
                    <Table.Td>
                      <Anchor component={Link} to={`/sandboxes/${sandbox.id}`}>
                        {sandbox.name}
                      </Anchor>
                      <Text size="xs" c="dimmed">
                        {sandbox.image}
                      </Text>
                    </Table.Td>
                    <Table.Td>
                      <SandboxState sandbox={sandbox} offline={machine.state === "offline"} />
                    </Table.Td>
                    <UsageCells sandbox={sandbox} />
                    <Table.Td>
                      <When at={sandbox.createdAt} />
                    </Table.Td>
                    <Table.Td>
                      {sandbox.state !== "deleting" && (
                        <Group gap="xs" justify="flex-end" wrap="nowrap">
                          <Button
                            size="xs"
                            variant="default"
                            disabled={stopped && Boolean(machine.unavailable)}
                            aria-label={`${stopped ? "Start" : "Stop"} ${sandbox.name}`}
                            onClick={() => run.mutate({ id: sandbox.id, running: stopped })}
                          >
                            {stopped ? "Start" : "Stop"}
                          </Button>
                          <DeleteSandbox sandbox={sandbox} />
                        </Group>
                      )}
                    </Table.Td>
                  </Table.Tr>
                )
              })}
            </List>
          )
        }
      </Loaded>
    </Section>
  )
}
