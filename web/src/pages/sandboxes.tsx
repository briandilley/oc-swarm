import { Alert, Anchor, Badge, Button, Checkbox, Code, Group, List as Points, Loader, ScrollArea, Stack, Table, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { notifications } from "@mantine/notifications"
import { useQuery } from "@tanstack/react-query"
import { type ReactNode, useState } from "react"
import { Link } from "react-router"

import { type Affected, type ClaudePlan, client, type Machine, request, type Sandbox, type Session, useApi, useChange } from "../api"
import { DIRECTLY } from "../network"
import { bytes, confirm, Empty, Gauge, List, Loaded, NameForm, openForm, Section, Trouble, When } from "../parts"
import { on } from "./plan-sign-in"

const STATES: Record<Sandbox["state"], { label: string; color: string; changing?: boolean }> = {
  starting: { label: "Starting", color: "blue", changing: true },
  running: { label: "Running", color: "green" },
  stopping: { label: "Stopping", color: "blue", changing: true },
  stopped: { label: "Stopped", color: "gray" },
  "falling-asleep": { label: "Falling asleep", color: "blue", changing: true },
  asleep: { label: "Asleep", color: "gray" },
  waking: { label: "Waking up", color: "blue", changing: true },
  deleting: { label: "Deleting", color: "blue", changing: true },
  failed: { label: "Failed", color: "red" },
}

export function SandboxState({ sandbox, offline }: { sandbox: Sandbox; offline: boolean }) {
  const { label, color, changing } = STATES[sandbox.state]
  const asleep =
    sandbox.state === "asleep"
      ? `${sandbox.sleptBecause ?? "Nobody used it for a while."} Its files are safe, and it wakes up once you use it.`
      : sandbox.sleptBecause
  const why = offline ? sandbox.stoppedBecause : sandbox.problem || sandbox.stoppedBecause || asleep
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
        <Text size="sm" mt={4} maw={360} style={{ overflowWrap: "anywhere" }}>
          {why}
        </Text>
      )}
      {!offline && sandbox.endedPrograms && (
        <Text size="sm" mt={4} maw={360} style={{ overflowWrap: "anywhere" }}>
          {sandbox.endedPrograms}
        </Text>
      )}
    </>
  )
}

/** Whether it sleeps, or will run soon because someone needs it. Using it wakes it up. */
export const sleeps = ({ state }: Sandbox) => state === "falling-asleep" || state === "asleep" || state === "waking"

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

/** Asks first. Whoever shares it with several sessions sees which. */
export function askToDelete(
  sandbox: Sandbox,
  machine: Machine | undefined,
  remove: () => void,
  done?: () => void,
) {
  if (sandbox.personal)
    return void openForm(`Delete ${sandbox.name}?`, <GoesAway sandbox={sandbox} machine={machine} done={done} />)
  confirm({
    title: `Delete ${sandbox.name}?`,
    text: "This also deletes all files in it.",
    action: "Delete",
    run: remove,
  })
}

function DeleteSandbox({ sandbox }: { sandbox: Sandbox }) {
  const remove = useChange(() => request("DELETE", `/sandboxes/${sandbox.id}`))
  return (
    <Button
      size="xs"
      color="red"
      variant="light"
      aria-label={`Delete ${sandbox.name}`}
      onClick={() => askToDelete(sandbox, undefined, () => remove.mutate())}
    >
      Delete
    </Button>
  )
}

/** The person's own sandboxes on a machine. */
export function Sandboxes({ machine, setUp }: { machine: Machine; setUp: ReactNode }) {
  const sandboxes = useApi<Sandbox[]>(`/machines/${machine.id}/sandboxes`, 2)
  return (
    <Loaded query={sandboxes}>
      {(all) => (
        <>
          <PersonalSandbox machine={machine} sandboxes={all.filter(({ personal }) => personal)} setUp={setUp} />
          <OtherSandboxes machine={machine} sandboxes={all.filter(({ personal }) => !personal)} />
        </>
      )}
    </Loaded>
  )
}

/** Where all of the person's sessions on a machine can work. */
function PersonalSandbox({ machine, sandboxes, setUp }: { machine: Machine; sandboxes: Sandbox[]; setUp: ReactNode }) {
  const { share } = machine
  const add = () =>
    openForm(
      "Add another sandbox",
      <Stack gap="sm">
        <Text size="sm">
          It stays like your first one, with its own files, tools and sign-ins. You choose between them when you start a session.
        </Text>
        {share.sandboxes - share.takenSandboxes === 1 && (
          <Text size="sm">
            This takes your last place here, so there is no room for a separate sandbox for {machine.direct ? "other work" : "code you don't trust"}.
          </Text>
        )}
        <NewSandbox machine={machine} personal />
      </Stack>,
    )
  return (
    <Section
      title={sandboxes.length > 1 ? "Your sandboxes" : "Your sandbox"}
      about="All your sessions on this machine can work here, each in its own folder. What you install or sign in to stays until you reset it."
      action={
        sandboxes.length > 0 && (
          <Button size="xs" variant="default" onClick={add} disabled={Boolean(machine.unavailable)}>
            Add another
          </Button>
        )
      }
    >
      {sandboxes.length > 0 ? (
        <SandboxList machine={machine} sandboxes={sandboxes} />
      ) : (
        <Group>
          {setUp}
          <Text size="sm" c="dimmed">
            {machine.unavailable ??
              (machine.full && `${machine.full.reason} You can still set it up, and it starts later.`) ??
              "You only do this once. OpenCode then offers this machine."}
          </Text>
        </Group>
      )}
    </Section>
  )
}

function NewSandbox({ machine, personal }: { machine: Machine; personal: boolean }) {
  return (
    <NameForm
      label="Name"
      button={personal ? "Add sandbox" : "Create sandbox"}
      save={async (name) => {
        await request("POST", `/machines/${machine.id}/sandboxes`, { name, personal })
        modals.closeAll()
        await client.invalidateQueries()
      }}
    />
  )
}

function OtherSandboxes({ machine, sandboxes }: { machine: Machine; sandboxes: Sandbox[] }) {
  const create = () => openForm("Create a sandbox", <NewSandbox machine={machine} personal={false} />)
  return (
    <Section
      title="Other sandboxes"
      about={
        machine.unavailable ??
        (machine.full && `${machine.full.reason} You can still create a sandbox, and start it later.`) ??
        (machine.direct
          ? "A sandbox is a private place to run code. On this machine it runs directly on the host, so only use it for code you trust."
          : "A sandbox is a private place to run code. It is kept apart from everyone else's work, and only connects as this machine allows.")
      }
      action={
        <Button size="xs" onClick={create} disabled={Boolean(machine.unavailable)}>
          Create sandbox
        </Button>
      }
    >
      {sandboxes.length > 0 ? <SandboxList machine={machine} sandboxes={sandboxes} /> : <Empty>No other sandboxes.</Empty>}
    </Section>
  )
}

function SandboxList({ machine, sandboxes }: { machine: Machine; sandboxes: Sandbox[] }) {
  return (
    <List head={["Name", "Status", "CPU", "Memory", "Disk", "Created", ""]} minWidth={760}>
      {sandboxes.map((sandbox) => (
        <Table.Tr key={sandbox.id}>
          <Table.Td>
            <Anchor component={Link} to={`/sandboxes/${sandbox.id}`}>
              {sandbox.name}
            </Anchor>
            <Text size="xs" c="dimmed">
              {sandbox.direct ? DIRECTLY : sandbox.image}
            </Text>
            <SessionsIn sandbox={sandbox} />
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
                <RunButton sandbox={sandbox} machine={machine} />
                {sandbox.personal ? <ResetButton sandbox={sandbox} machine={machine} /> : <DeleteSandbox sandbox={sandbox} />}
              </Group>
            )}
          </Table.Td>
        </Table.Tr>
      ))}
    </List>
  )
}

function canStart(sandbox: Sandbox, machine: Machine | undefined) {
  // It has its slot already, so it doesn't matter whether there is one for a new sandbox.
  return machine?.state === "online" && !(machine.personal.find(({ id }) => id === sandbox.id) ?? machine).full
}

/** What the person can stop, so that something else of theirs has a place. */
export function InTheWay({ machine }: { machine: string }) {
  const sandboxes = useApi<Sandbox[]>(`/machines/${machine}/sandboxes`, 2)
  const running = sandboxes.data?.filter(({ state }) => ["starting", "waking", "running"].includes(state))
  return running?.map((sandbox) => (
    <Stack key={sandbox.id} gap={4}>
      <Group gap="sm">
        <Text size="sm">{sandbox.name}</Text>
        <RunButton sandbox={sandbox} machine={undefined} />
      </Group>
      <SessionsIn sandbox={sandbox} />
    </Stack>
  ))
}

const sessionsId = (sandbox: Sandbox) => `sessions-in-${sandbox.id}`

/** Which of the person's sessions work in a sandbox, so that they know what stopping it interrupts. */
function SessionsIn({ sandbox }: { sandbox: Sandbox }) {
  const sessions = useApi<Session[]>("/sessions", 2)
  const inside = (sessions.data ?? []).filter(({ sandboxId }) => sandboxId === sandbox.id)
  if (inside.length === 0) return null
  const has = (...states: Session["state"][]) => inside.some(({ state, offline }) => !offline && states.includes(state))
  return (
    <Group id={sessionsId(sandbox)} gap="xs">
      <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
        {latest(inside)}
      </Text>
      {has("working", "cloning") ? (
        <Badge variant="light" color="blue">
          Agent at work
        </Badge>
      ) : (
        has("asking") && (
          <Badge variant="light" color="orange">
            Needs your answer
          </Badge>
        )
      )}
    </Group>
  )
}

/** Names the two latest sessions. The server lists those first. */
function latest(sessions: Session[]) {
  const names = sessions.slice(0, 2).map(({ title }) => title || "New session")
  const more = sessions.length - names.length
  return more > 0 ? `${names.join(", ")} and ${more} more` : names.join(" and ")
}

/** Without a machine, the person can only stop the sandbox. */
export function RunButton({ sandbox, machine }: { sandbox: Sandbox; machine: Machine | undefined }) {
  const run = useChange((running: boolean) => request("PATCH", `/sandboxes/${sandbox.id}`, { running }))
  const asleep = sandbox.state === "asleep" || sandbox.state === "falling-asleep"
  const stopped = asleep || sandbox.state === "stopped" || sandbox.state === "failed"
  const label = asleep ? "Wake up" : stopped ? "Start" : "Stop"
  const press = () => {
    if (stopped || !sandbox.personal) return run.mutate(stopped)
    confirm({
      title: `Stop ${sandbox.name}?`,
      text: "This ends everything that runs in it, for all your sessions in it. Their files stay. It starts again when a session needs it.",
      action: "Stop",
      run: () => run.mutate(false),
    })
  }
  return (
    <Button
      size="xs"
      variant="default"
      disabled={stopped && !canStart(sandbox, machine)}
      aria-label={`${label} ${sandbox.name}`}
      aria-describedby={sessionsId(sandbox)}
      onClick={press}
    >
      {label}
    </Button>
  )
}

export function ResetButton({ sandbox, machine, done }: { sandbox: Sandbox; machine: Machine; done?: (id: string) => void }) {
  return (
    <Button
      size="xs"
      color="red"
      variant="light"
      disabled={machine.state !== "online"}
      aria-label={`Reset ${sandbox.name}`}
      onClick={() => openForm(`Reset ${sandbox.name}?`, <GoesAway sandbox={sandbox} machine={machine} reset done={done} />)}
    >
      Reset
    </Button>
  )
}

/** Shows what goes with a personal sandbox before the person decides. */
export function GoesAway(props: {
  sandbox: Sandbox
  machine: Machine | undefined
  reset?: boolean
  /** The person doesn't want the machine any more. These are the logins there that nothing else needs. */
  remove?: ClaudePlan[]
  done?: ((id: string) => void) | undefined
}) {
  const { sandbox, machine, reset, remove, done } = props
  const [signOut, setSignOut] = useState(true)
  const affected = useQuery({
    queryKey: [`/sandboxes/${sandbox.id}/sessions`],
    queryFn: () => request<Affected[]>("GET", `/sandboxes/${sandbox.id}/sessions`),
    // It looks at the files of all sessions, and what the person reads shouldn't move.
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
  })
  const go = useChange(
    async () => {
      const path = `/sandboxes/${sandbox.id}`
      // The server refuses if there are more by now.
      const shown = { sessions: affected.data?.map(({ id }) => id) }
      if (!reset) {
        await request("DELETE", path, shown)
        // The sandbox is gone by now, so this can't hold up the rest.
        if (remove && signOut) await signOutOf(remove)
        return
      }
      return request<{ id: string }>("POST", `${path}/reset`, shown)
    },
    {
      quiet: true,
      done: (made) => {
        modals.closeAll()
        done?.(made?.id ?? "")
      },
    },
  )
  return (
    <Stack>
      <div>
        <Text size="sm">This deletes everything in this sandbox:</Text>
        <Points size="sm" mt={4} withPadding>
          <Points.Item>
            All files of its sessions, also those that Git ignores, such as <Code>.env</Code>
          </Points.Item>
          <Points.Item>Everything outside the sessions' folders, such as sign-ins, installed tools, system packages and settings</Points.Item>
        </Points>
        {reset && (
          <Text size="sm" mt={4}>
            You get a new, empty one.
            {sandbox.resetChangesRoot &&
              (sandbox.root ? " Agents can't install system packages there." : " Agents are root there, so they can install system packages.")}
          </Text>
        )}
      </div>
      {affected.isPending && (
        <Group gap="xs">
          <Loader size="xs" />
          <Text size="sm">Looking for work that isn't saved anywhere else…</Text>
        </Group>
      )}
      {affected.error && <Trouble error={affected.error} retry={() => void affected.refetch()} />}
      {affected.data && affected.data.length > 0 && (
        <>
          <Text size="sm">These sessions can't go on after that. You can still read them.</Text>
          <ScrollArea.Autosize mah={280}>
            <List head={["Session", "Only here"]}>
              {affected.data.map((session) => (
                <Table.Tr key={session.id}>
                  <Table.Td style={{ overflowWrap: "anywhere" }}>{session.title || "New session"}</Table.Td>
                  <Table.Td>{unsavedIn(session)}</Table.Td>
                </Table.Tr>
              ))}
            </List>
          </ScrollArea.Autosize>
          <Text size="xs" c="dimmed">
            This is what Git in the sandbox says. It doesn't count files that Git ignores.
          </Text>
          {affected.data.some(({ unsaved }) => !unsaved) && <Text size="sm">{whyUnknown(sandbox, machine)}</Text>}
        </>
      )}
      {affected.data?.length === 0 && <Text size="sm">No session works in it.</Text>}
      {remove && remove.length > 0 && (
        <Checkbox
          label="Also sign out of Claude there"
          description={`No other machine that you set up uses ${remove.map(({ name }) => name).join(" or ")}. Agents that still use that there stop.`}
          checked={signOut}
          onChange={(event) => setSignOut(event.currentTarget.checked)}
        />
      )}
      {go.error && (
        <Alert color="red" role="alert">
          <Stack gap="xs" align="flex-start">
            {go.error.message}
            <Button
              size="compact-xs"
              variant="default"
              onClick={() => {
                go.reset()
                void affected.refetch()
              }}
            >
              Look again
            </Button>
          </Stack>
        </Alert>
      )}
      <Group justify="flex-end">
        <Button variant="default" onClick={() => modals.closeAll()}>
          Cancel
        </Button>
        <Button
          color="red"
          disabled={!affected.data || affected.isFetching || Boolean(go.error)}
          loading={go.isPending}
          onClick={() => go.mutate()}
        >
          {reset ? "Reset" : remove ? "Remove" : "Delete"}
        </Button>
      </Group>
    </Stack>
  )
}

async function signOutOf(plans: ClaudePlan[]) {
  try {
    await Promise.all(plans.map(({ id, machines }) => request("DELETE", `/claude-plans/${id}${on(machines[0]?.id)}`)))
  } catch (error) {
    notifications.show({
      color: "red",
      title: "You are still signed in to Claude there",
      message: `${(error as Error).message} You can sign out under AI connections.`,
      autoClose: 15_000,
    })
  }
}

/** Why the list can't say what isn't saved, and what helps. */
function whyUnknown(sandbox: Sandbox, machine: Machine | undefined) {
  if (machine?.state === "offline") return "This machine is offline, so nobody can tell at the moment what isn't saved."
  if (sandbox.state === "running") return "Git couldn't tell for every session. The sandbox may not have it."
  if (canStart(sandbox, machine) && sleeps(sandbox)) return "This sandbox is asleep. Wake it up first to see what isn't saved."
  if (canStart(sandbox, machine)) return "This sandbox isn't running. Start it first to see what isn't saved."
  return "This sandbox isn't running and can't be started now, so nobody can tell what isn't saved."
}

function unsavedIn({ unsaved }: Affected) {
  if (!unsaved) return "Unknown"
  const { files, commits, stashes } = unsaved
  const parts = [
    files && `${files} ${files === 1 ? "file" : "files"} not committed`,
    commits && `${commits} ${commits === 1 ? "commit" : "commits"} not pushed`,
    stashes && `${stashes} ${stashes === 1 ? "stash" : "stashes"}`,
  ].filter(Boolean)
  return parts.length ? parts.join(", ") : "Nothing"
}
