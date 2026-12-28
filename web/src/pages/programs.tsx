import { Alert, Anchor, Badge, Box, Button, Progress, Stack, Table, Text } from "@mantine/core"
import { Link } from "react-router"

import { type HostPrograms, type ProgramOnHost, request, useApi, useChange } from "../api"
import { confirm, Empty, Loaded, Page, When } from "../parts"
import { GoBackButton, names, NewerVersions, onHosts, PLANS } from "./programs-newer"

/** The next one for all hosts that take it, once it can be of use anywhere. */
function UpdateAll({ programs: { openCode, program, goesBackTo, mark, hosts } }: { programs: HostPrograms }) {
  const update = useChange(() => request("POST", "/programs/use", { program, mark }), { quiet: true })
  const isWaiting = ({ chosen, state, untested }: ProgramOnHost) => !chosen && state !== "refuses" && (untested ? untested.missesFixes && untested.canTakeOwn : state !== "current")
  const waiting = hosts.filter(isWaiting)
  if (!program || waiting.length === 0) return null
  // A newer version of the swarm often has the same OpenCode.
  const same = waiting.filter((host) => host.openCode === openCode).map(({ name }) => name)
  const isSame = same.length === waiting.length
  const stuck = waiting
    .filter((host) => host.openCode && host.openCode !== openCode && !goesBackTo.includes(host.openCode))
    .map(({ name }) => name)
  const ask = () =>
    confirm({
      title: isSame ? "Use this server's agent program on all hosts?" : `Use OpenCode ${openCode} on all hosts?`,
      text: (
        <>
          Agents finish what they do first, and conversations stay. New prompts can wait for up to 10 minutes. Hosts that are offline or need a newer worker
          follow later. Hosts that take no programs from the server stay as they are.
          {same.length > 0 && (
            <Text size="sm" mt="sm">
              {`${isSame ? "" : `On ${same.join(", ")}: `}OpenCode stays at ${openCode}. Only the swarm's own part of the program that runs agents changes.`}
            </Text>
          )}
          {stuck.length > 0 && <Text size="sm" mt="sm">{`You can't go back afterward on: ${stuck.join(", ")}. Nobody tried that with the version there.`}</Text>}
        </>
      ),
      action: "Update all hosts",
      harmless: true,
      run: update.mutate,
    })
  return (
    <Stack gap="xs" align="flex-start">
      {update.error && <Alert color="red">{update.error.message}</Alert>}
      <Button onClick={ask} loading={update.isPending}>
        Update all hosts
      </Button>
    </Stack>
  )
}

/** To the version from before, on all hosts that can. */
function GoBack({ programs: { mark, hosts } }: { programs: HostPrograms }) {
  // Those with a version that nobody tested have a button of their own, or this would change others too.
  const able = hosts.filter(({ goesBackTo, untested }) => goesBackTo && !untested)
  const only = hosts.some(({ untested }) => untested) ? { hosts: able.map(({ id }) => id) } : {}
  const back = useChange(() => request("POST", "/programs/back", { mark, ...only }), { quiet: true })
  if (able.length === 0) return null
  const versions = [...new Set(able.map(({ goesBackTo }) => goesBackTo))]
  const same = able.filter(({ openCode, goesBackTo }) => openCode === goesBackTo)
  const isSame = same.length === able.length
  const version = !isSame && versions.length === 1 && same.length === 0 ? versions[0] : null
  const what = version ? `OpenCode ${version}` : isSame ? "the agent program from before" : "the versions from before"
  // While hosts have different versions, nobody could tell which ones this is about.
  const differ = new Set(hosts.map(({ openCode }) => openCode)).size > 1
  const ask = () =>
    confirm({
      title: `Go back to ${what}?`,
      text: `${isSame && versions.length === 1 ? `OpenCode stays at ${versions[0]}. ` : ""}All conversations stay, also those from after the update. Agents finish what they do first, and new prompts can wait for up to 10 minutes. This is for: ${names(able)}.`,
      action: "Go back",
      harmless: true,
      run: back.mutate,
    })
  return (
    <Stack gap="xs" align="flex-start">
      {back.error && <Alert color="red">{back.error.message}</Alert>}
      <GoBackButton to={differ ? `${version ?? what} on ${onHosts(able)}` : what} ask={ask} loading={back.isPending} />
    </Stack>
  )
}

/** Which OpenCode the agents on each host run, and how far it is with the one of this server. */
export function Programs() {
  const programs = useApi<HostPrograms>("/programs")
  return (
    <Page
      title="OpenCode on your hosts"
      up={[{ to: "/hosts", label: "Hosts" }]}
      about="Agents run OpenCode on your hosts. Hosts fetch the version that came with this server, and try it out before any agent runs it."
    >
      <Loaded query={programs}>
        {({ openCode, hosts, ...rest }) => (
          <Stack gap="lg">
            <Text>
              {openCode
                ? `This server came with OpenCode ${openCode}.`
                : "This server came without OpenCode, so agents run the one that came with the worker on their host."}
            </Text>
            <UpdateAll programs={{ openCode, hosts, ...rest }} />
            {hosts.length === 0 ? (
              <Empty>No hosts yet.</Empty>
            ) : (
              // Without scrolling sideways, because people have to see at once why something failed.
              <Table verticalSpacing="sm" layout="fixed">
                <Table.Thead>
                  <Table.Tr>
                    <Table.Th w={{ base: "36%", sm: "20%" }}>Host</Table.Th>
                    <Table.Th w={150} visibleFrom="sm">
                      Agents run
                    </Table.Th>
                    <Table.Th>Version of this server</Table.Th>
                  </Table.Tr>
                </Table.Thead>
                <Table.Tbody>
                  {hosts.map((host) => (
                    <OnHost key={host.id} host={host} own={openCode} />
                  ))}
                </Table.Tbody>
              </Table>
            )}
            <GoBack programs={{ openCode, hosts, ...rest }} />
            <NewerVersions programs={{ openCode, hosts, ...rest }} />
          </Stack>
        )}
      </Loaded>
    </Page>
  )
}

function OnHost({ host, own }: { host: ProgramOnHost; own: string | null }) {
  const version = host.openCode ? `OpenCode ${host.openCode}` : "Unknown"
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>
        <Anchor component={Link} to={`/hosts/${host.id}`}>
          {host.name}
        </Anchor>
        <Text size="xs" c="dimmed" hiddenFrom="sm">
          {version}
        </Text>
        {host.untested && (
          <Box hiddenFrom="sm">
            <NotTested />
          </Box>
        )}
      </Table.Td>
      <Table.Td visibleFrom="sm">
        {version}
        {host.untested && (
          <div>
            <NotTested />
          </div>
        )}
      </Table.Td>
      <Table.Td>
        <Progressing host={host} own={own} />
      </Table.Td>
    </Table.Tr>
  )
}

const NotTested = () => (
  <Badge variant="light" color="yellow" tt="none">
    Not tested
  </Badge>
)

/** On a host that has a version which nobody tested with the swarm. */
function Trying({ host }: { host: ProgramOnHost }) {
  const { untested, change, openCode } = host
  if (!untested) return null
  const plans = untested.failingPlans.map((plan) => PLANS[plan])
  return (
    <>
      {!change && <Text size="sm">Has the version that you tried.</Text>}
      {untested.since && (
        <Text size="sm" c="dimmed">
          Chosen <When at={untested.since} />
        </Text>
      )}
      {plans.length > 0 && <Text size="sm">{`Agents with a ${plans.join(" or ")} plan don't work here.`}</Text>}
      {untested.missesFixes && <Text size="sm">{`This host misses the latest fixes of the swarm, because its OpenCode ${openCode} was built before the last update.`}</Text>}
    </>
  )
}

function Progressing({ host, own }: { host: ProgramOnHost; own: string | null }) {
  const retry = useChange(() => request("POST", `/hosts/${host.id}/program/retry`))
  const { change } = host
  if (host.untested && !change && !host.cantStart && host.state !== "tooOld") return <Trying host={host} />
  if (own === null && !change && !host.cantStart) return null
  const isSame = own !== null && host.openCode === own
  // What an administrator chose for it comes first.
  const { state, percent, problem } = change ?? host
  const failed = state === "failed" || state === "failedForSome" || state === "refuses"
  // A host that refuses programs says the same already.
  const cantStart = state === "refuses" && problem ? "" : host.cantStart
  // They have none that they could keep.
  const isTold = cantStart !== "" && state === "failedForSome"
  const goesOn = state === null || ["waiting", "fetching", "checking", "changing"].includes(state)
  return (
    <Stack gap={4} align="flex-start" style={{ overflowWrap: "anywhere" }}>
      <Trying host={host} />
      {change && (
        <Text size="sm">{isSame ? "Changes to the agent program from before, with the same OpenCode." : `Changes to OpenCode ${host.openCode ?? "from its worker"}.`}</Text>
      )}
      {!change && isSame && !host.chosen && state !== "current" && state !== "refuses" && (
        <Text size="sm">This server has another agent program with the same OpenCode.</Text>
      )}
      {!isTold && (own !== null || change) && <Text size="sm">{!host.online && goesOn ? "Offline. It goes on once the host is back." : describe({ state, percent, problem })}</Text>}
      {host.online && state === "fetching" && <Progress w="100%" value={percent} size="sm" aria-label={`${host.name} is fetching it`} />}
      {problem && !isTold && (
        <Text size="sm" c={failed ? "red" : "dimmed"}>
          {failed ? sentence(problem) : problem}
        </Text>
      )}
      {cantStart && (
        <>
          <Text size="sm">Some agents can't start here at all. Their conversations are still there.</Text>
          <Text size="sm" c="red">
            {sentence(cantStart)}
          </Text>
        </>
      )}
      {host.canRetry && (
        <Button size="compact-sm" variant="default" onClick={() => retry.mutate()} loading={retry.isPending} aria-label={`Try again on ${host.name}`}>
          Try again
        </Button>
      )}
    </Stack>
  )
}

/** The check only names the step that failed. Everything else is a sentence already. */
const sentence = (problem: string) => (problem.endsWith(".") ? problem : `The check failed at this step: ${problem}.`)

function describe({ state, percent, problem }: Pick<ProgramOnHost, "state" | "percent" | "problem">) {
  switch (state) {
    case "refuses":
      return problem
        ? "Some agents can't start here: the program that came with the worker can't go on with their files, and this host takes none from the server. Install a newer worker, or start the worker without SWARM_ONLY_OWN_AGENT=1 to allow them again."
        : "This host takes no programs from the server. Update it by hand, together with its worker."
    case "tooOld":
      return "Update the worker on this host once."
    case "current":
      return "Up to date"
    case "waiting":
      return problem ? "Waits, and tries again by itself." : "Waits to fetch it"
    case "fetching":
      return problem ? "Couldn't fetch it, and tries again by itself." : `Fetching it: ${percent}%`
    case "checking":
      return "Trying it out"
    case "ready":
      return "Ready. It worked here, but agents don't run it yet."
    case "changing":
      return "Some agents are still at work. They change once they are done."
    case "failedForSome":
      return "It didn't work with the files of some agents. They keep the one that they have."
    case "failed":
      return "It didn't work on this host, so agents keep the one that they have."
    case null:
      return "The host hasn't said yet."
  }
}
