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
  // What the host last said may no longer be true.
  if (offline)
    return (
      <Badge variant="light" color="gray">
        {sandbox.state === "deleting" ? "Deleted once the machine is back" : "Machine offline"}
      </Badge>
    )
  const { label, color, changing } = STATES[sandbox.state]
  return (
    <>
      <Badge variant="light" color={color} leftSection={changing && <Loader size={10} color={color} />}>
        {label}
      </Badge>
      {sandbox.problem && (
        <Text size="sm" mt={4} maw={360}>
          {sandbox.problem}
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

/** The person's own sandboxes on a machine. */
export function Sandboxes({ machine }: { machine: Machine }) {
  const path = `/machines/${machine.id}/sandboxes`
  const sandboxes = useApi<Sandbox[]>(path, 2)
  const run = useChange(({ id, running }: { id: string; running: boolean }) =>
    request("PATCH", `/sandboxes/${id}`, { running }),
  )
  const remove = useChange((id: string) => request("DELETE", `/sandboxes/${id}`))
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
        "A sandbox is a private place to run code. It can't reach the machine, the network or anyone else's work."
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
                                run: () => remove.mutate(sandbox.id),
                              })
                            }
                          >
                            Delete
                          </Button>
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
