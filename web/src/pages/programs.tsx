import { Alert, Anchor, Button, Progress, Stack, Table, Text } from "@mantine/core"
import { Link } from "react-router"

import { type HostPrograms, type ProgramOnHost, request, useApi, useChange } from "../api"
import { confirm, Empty, List, Loaded, Page } from "../parts"

/** The next one for all hosts that take it, once it can be of use anywhere. */
function UpdateAll({ programs: { openCode, program, mark, hosts } }: { programs: HostPrograms }) {
  const update = useChange(() => request("POST", "/programs/use", { program, mark }), { quiet: true })
  const waiting = hosts.filter(({ chosen, state }) => !chosen && state !== "current" && state !== "refuses")
  if (!program || waiting.length === 0) return null
  const ask = () =>
    confirm({
      title: `Use OpenCode ${openCode} on all hosts?`,
      text: "Agents finish what they do first, and conversations stay. New prompts can wait for up to 10 minutes. Hosts that are offline or need a newer worker follow later. Hosts that take no programs from the server stay as they are.",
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
              <List head={["Host", "Agents run", "Version of this server"]} minWidth={560}>
                {hosts.map((host) => (
                  <Table.Tr key={host.id}>
                    <Table.Td>
                      <Anchor component={Link} to={`/hosts/${host.id}`}>
                        {host.name}
                      </Anchor>
                    </Table.Td>
                    <Table.Td>{host.openCode ? `OpenCode ${host.openCode}` : "Unknown"}</Table.Td>
                    <Table.Td>
                      <Progressing host={host} hasOne={openCode !== null} />
                    </Table.Td>
                  </Table.Tr>
                ))}
              </List>
            )}
          </Stack>
        )}
      </Loaded>
    </Page>
  )
}

function Progressing({ host, hasOne }: { host: ProgramOnHost; hasOne: boolean }) {
  if (!hasOne) return null
  const { state, percent, problem } = host
  const failed = state === "failed" || state === "failedForSome"
  const goesOn = state === null || ["waiting", "fetching", "checking", "changing"].includes(state)
  return (
    <Stack gap={4} style={{ overflowWrap: "anywhere" }}>
      <Text size="sm">{!host.online && goesOn ? "Offline. It goes on once the host is back." : describe(host)}</Text>
      {host.online && state === "fetching" && <Progress value={percent} size="sm" aria-label={`${host.name} is fetching it`} />}
      {problem && (
        <Text size="sm" c={failed ? "red" : "dimmed"}>
          {/* The check only names the step that failed. Everything else is a sentence. */}
          {failed && !problem.endsWith(".") ? `The check failed at this step: ${problem}.` : problem}
        </Text>
      )}
    </Stack>
  )
}

function describe({ state, percent, problem }: ProgramOnHost) {
  switch (state) {
    case "refuses":
      return "This host takes no programs from the server. Update it by hand, together with its worker."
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
