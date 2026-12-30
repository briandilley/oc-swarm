import { Alert, Button, Checkbox, Group, List as Points, Radio, Stack, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { type Backend, DIRECT, type Host, type MachineSettings, request, useChange } from "../api"
import { confirm, cores, openForm, Section, Setting } from "../parts"

/** Sandboxes in accounts directly on a host, which an administrator has to turn on. Hosts that never
 * could have them don't show this. */
export function DirectSandboxes({ host }: { host: Host }) {
  const path = `/hosts/${host.id}/direct`
  const stop = useChange(() => request("DELETE", path))
  const offered = host.backends.find(({ name }) => name === DIRECT)
  if (!offered && !host.direct) return null
  const noSandboxes = offered ? offered.problem : "The worker on this host doesn't offer them any more."
  const noAgents = offered?.agentsProblem
  // Where Docker works, agents run in containers, and nobody misses this.
  const missesAgents = noAgents && !hasContainers(host)
  // One of them is enough to turn this on.
  const problem = noAgents === "" ? "" : noSandboxes
  return (
    <Section
      title="Sandboxes directly on this host"
      about="They need neither containers nor virtual machines, but keep people and projects apart less well than those."
    >
      {problem && (
        <Alert color="yellow" mb="sm" title="This host can't run them now">
          {problem}
        </Alert>
      )}
      {!problem && (noSandboxes || missesAgents) && (
        <Alert color="yellow" mb="sm" title={`This host can't run ${noSandboxes ? "sandboxes" : "agents"} like that now`}>
          {noSandboxes || noAgents}
        </Alert>
      )}
      {host.direct && !problem && offered?.warning && (
        <Alert color="yellow" mb="sm">
          {offered.warning}
        </Alert>
      )}
      <Setting
        title={host.direct ? "On" : "Off"}
        about={
          host.direct
            ? [!noSandboxes && "Its machines can be set up to use them.", offered?.most && aboutMost(offered.most, offered.systems.includes("macos"))].filter(Boolean).join(" ")
            : "No machine here can use them. If some were made before, they are stopped and keep their files."
        }
      >
        {host.direct ? (
          <Button
            size="xs"
            variant="default"
            aria-label="Turn off sandboxes directly on this host"
            onClick={() =>
              confirm({
                title: "Turn off sandboxes directly on this host?",
                text: "Those that run now stop, which ends what runs in them, and none can start until you turn this on again. Their files stay.",
                action: "Turn off",
                run: () => stop.mutate(),
              })
            }
          >
            Turn off
          </Button>
        ) : (
          <Button
            size="xs"
            variant="default"
            aria-label="Turn on sandboxes directly on this host"
            disabled={Boolean(problem)}
            onClick={() => openForm("Sandboxes directly on this host", <TurnOn path={path} host={host} offered={offered} />)}
          >
            Turn on
          </Button>
        )}
      </Setting>
    </Section>
  )
}

const hasContainers = ({ backends }: Host) => backends.some(({ containers, problem }) => containers && !problem)

/** Whether new agents run directly on the host. Only a Mac can do that, and only does where containers don't work. */
export const putsAgentsOnHost = (host: Host) =>
  host.direct &&
  !hasContainers(host) &&
  host.backends.some(({ name, agentsProblem }) => name === DIRECT && agentsProblem === "")

/** Root on the host decides that, so nobody can change it here. */
function aboutMost({ sandboxes, cpuMillis, memoryMb }: NonNullable<Backend["most"]>, isMac: boolean) {
  const together = [cpuMillis && cores(cpuMillis / 1000), memoryMb && `${memoryMb / 1024} GB of memory`].filter(Boolean)
  return [
    sandboxes && `This computer's settings allow ${sandboxes === 1 ? "1 sandbox" : `${sandboxes} sandboxes`}.`,
    together.length > 0 &&
      (isMac
        ? `The swarm lets those that run have ${together.join(" and ")} together, but macOS doesn't enforce that.`
        : `All that run can use ${together.join(" and ")} together.`),
  ]
    .filter(Boolean)
    .join(" ")
}

/** Says what it means first. If the swarm's server may be on the same computer, it asks once more. */
function TurnOn({ path, host, offered }: { path: string; host: Host; offered?: Backend }) {
  const isMac = offered?.systems.includes("macos")
  const [said, setSaid] = useState<string | null>(host.besideServer ? "here" : null)
  const [asksAgain, setAsksAgain] = useState(false)
  const [accepted, setAccepted] = useState(false)
  const save = useChange(() => request("PUT", path, { server: said }), { quiet: true, done: () => modals.closeAll() })
  const problem = save.error && (
    <Alert color="red" role="alert">
      {save.error.message}
    </Alert>
  )
  if (asksAgain)
    return (
      <form
        onSubmit={(event) => {
          event.preventDefault()
          save.mutate()
        }}
      >
        <Stack>
          {problem}
          <Alert color="red" title={host.besideServer ? "The swarm's server runs on this computer" : "The swarm's server may run on this computer"}>
            Whoever breaks out of a sandbox here would be right next to the server's data. That is everyone's sessions, saved
            sign-ins and keys, and control over all other hosts.
          </Alert>
          <Text size="sm">It is much safer to run agents directly only on a computer without the server.</Text>
          <Checkbox
            label="I accept this risk for everyone in this swarm"
            checked={accepted}
            onChange={(event) => setAccepted(event.currentTarget.checked)}
          />
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setAsksAgain(false)}>
              Back
            </Button>
            <Button type="submit" color="red" disabled={!accepted} loading={save.isPending}>
              Turn on anyway
            </Button>
          </Group>
        </Stack>
      </form>
    )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        if (said === "here") setAsksAgain(true)
        else save.mutate()
      }}
    >
      <Stack>
        {problem}
        <Text size="sm">
          Programs in these sandboxes run in accounts directly on this computer, without a container or a virtual machine.
        </Text>
        <Points size="sm" spacing="xs" withPadding>
          <Points.Item>
            All sandboxes share this computer's {isMac ? "macOS" : "Linux"}. A mistake in it can let project code out, to other
            people's sandboxes and everything else here.
          </Points.Item>
          <Points.Item>
            Every program on this computer can connect to what an agent starts on <b>localhost</b>. It can also take the port
            first, and then answer instead.
          </Points.Item>
          <Points.Item>
            They always have the normal network, so they reach other devices at home and services on this computer. They
            also reach services that only listen on this computer's <b>127.0.0.1</b>
            {isMac ? "." : ", and every container here that has a network, also ports that it doesn't publish."}
          </Points.Item>
          {isMac && (
            <>
              <Points.Item>
                <b>A deleted sandbox can leave something behind.</b> macOS doesn't let its account be deleted, so the account is
                emptied, and only the same person gets it again. If it can't be emptied well enough, nobody does, and an
                administrator has to remove it here by hand. A few folders of macOS stay in it, and nobody can check that
                they are empty. So something could still get from one project of a person into another one of theirs.
              </Points.Item>
              <Points.Item>
                <b>macOS can't limit how much memory or processor time a sandbox uses.</b> The size of its machine only counts when
                the swarm decides whether another one may start. A single sandbox can slow down everything else here, and builds in
                several at once slow down the whole Mac.
              </Points.Item>
              <Points.Item>
                <b>They reach every folder here that is open to everybody,</b> such as <b>/Users/Shared</b>, folders on other disks,
                and home folders that somebody has opened. What everybody may change there, they can change too.
              </Points.Item>
            </>
          )}
          <Points.Item>
            Does this computer get its users from a directory service, such as LDAP? The swarm can't see all of those user
            numbers. Make sure first that nobody there gets one from 70000 to 99999{isMac ? "" : ", also not for containers"}.
            They could open the files of sandboxes.
          </Points.Item>
        </Points>
        <Text size="sm">Turn this on only for people and projects you trust.</Text>
        {offered?.warning && <Alert color="yellow">{offered.warning}</Alert>}
        {host.besideServer ? (
          <Alert color="yellow">The swarm's server runs on this computer too, so there is one more question.</Alert>
        ) : (
          <Radio.Group label="Does the swarm's server run on this computer?" value={said} onChange={setSaid}>
            <Stack gap="xs" mt="xs">
              <Radio value="elsewhere" label="No, on another computer" />
              <Radio value="here" label="Yes, or I'm not sure" description="Also if it runs in a container or virtual machine here." />
            </Stack>
          </Radio.Group>
        )}
        <Group justify="flex-end">
          <Button variant="default" onClick={() => modals.closeAll()}>
            Cancel
          </Button>
          <Button type="submit" disabled={!said} loading={save.isPending}>
            {said === "here" ? "Continue" : "Turn on"}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

/** For a machine that uses them or may be set up to, while its host has them off. */
export const DirectIsOff = ({ host }: Pick<MachineSettings, "host">) => (
  <Alert color="yellow" title="These are off on this host">
    Turn them on first, on the page of the host “{host.name}”. Until then, none can run.
  </Alert>
)
