import { Anchor, Badge, Button, Group, Stack, Table, Text } from "@mantine/core"
import { useInfiniteQuery } from "@tanstack/react-query"
import { Link } from "react-router"

import { inLine } from "../../../plugin/src/text"
import { request, type SharedCall, type Shares, useApi } from "../api"
import { List, Loaded, Page, Section, When } from "../parts"

const ALLOWED: Record<NonNullable<SharedCall["answer"]>, string> = {
  once: "Once",
  session: "For the session",
  before: "Before, for the session",
  refuse: "No",
}
const OUTCOMES: Record<SharedCall["outcome"], string> = {
  asking: "Waits for your answer",
  running: "Running",
  done: "Done",
  failed: "Failed",
  refused: "Didn't happen",
  stopped: "Stopped",
  unknown: "Nobody knows whether it happened",
}

type Calls = { calls: SharedCall[]; more: boolean }

/** What a person's devices share with their agents, and what those did with it. */
export function SharedTools() {
  const shares = useApi<Shares[]>("/shared-tools")
  const calls = useInfiniteQuery({
    queryKey: ["/shared-tools/calls"],
    queryFn: ({ pageParam }) => request<Calls>("GET", `/shared-tools/calls${pageParam ? `?before=${pageParam}` : ""}`),
    initialPageParam: "",
    getNextPageParam: (page) => (page.more ? page.calls.at(-1)?.id : undefined),
    refetchInterval: 5_000,
  })
  return (
    <Page
      title="Tools you share"
      about="Your agents can use MCP servers of your own devices, such as a browser. You choose them in OpenCode on the device."
    >
      <Section title="Shared now" about="These tools work outside the sandbox. Each session asks you before it uses an MCP server.">
        <Loaded query={shares}>
          {(devices) =>
            devices.length === 0 ? (
              <Text c="dimmed">None of your devices shares anything.</Text>
            ) : (
              <Stack gap="md">
                {devices.map((device) => (
                  <Device key={device.id} device={device} />
                ))}
              </Stack>
            )
          }
        </Loaded>
      </Section>
      <Section
        title="What your agents did"
        about="The last 30 days. Administrators can't open this list. The session has what a tool was asked and what it returned."
      >
        <Loaded query={calls}>
          {({ pages }) => {
            const all = pages.flatMap((page) => page.calls)
            if (all.length === 0) return <Text c="dimmed">Your agents haven't used any of these tools.</Text>
            return (
              <>
                <List head={["Time", "Tool", "Session", "Allowed", "Outcome"]} minWidth={720}>
                  {all.map((call) => (
                    <Call key={call.id} call={call} />
                  ))}
                </List>
                {calls.hasNextPage && (
                  <Button variant="default" mt="md" loading={calls.isFetchingNextPage} onClick={() => calls.fetchNextPage()}>
                    Show older ones
                  </Button>
                )}
              </>
            )
          }}
        </Loaded>
      </Section>
    </Page>
  )
}

function Device({ device }: { device: Shares }) {
  return (
    <div>
      <Group gap="xs">
        <Text fw={500} style={{ overflowWrap: "anywhere" }}>
          {inLine(device.name)}
        </Text>
        {device.away && (
          <Badge variant="light" color="gray">
            Away
          </Badge>
        )}
      </Group>
      {device.away && (
        <Text size="sm" c="dimmed">
          The tools work again once OpenCode is open there.
        </Text>
      )}
      {device.servers.map((server) => (
        <Text key={server.name} size="sm" style={{ overflowWrap: "anywhere" }}>
          {inLine(server.name)}{" "}
          <Text span inherit c="dimmed">
            {server.tools.map(inLine).join(", ")}
          </Text>
        </Text>
      ))}
    </div>
  )
}

function Call({ call }: { call: SharedCall }) {
  return (
    <Table.Tr>
      <Table.Td style={{ whiteSpace: "nowrap" }}>
        <When at={call.at} />
      </Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>
        {inLine(call.tool)}
        <Text size="sm" c="dimmed">
          {inLine(call.server)} on {inLine(call.device)}
        </Text>
      </Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>
        {call.sessionId ? (
          <Anchor component={Link} to={`/sessions/${call.sessionId}`} inherit>
            {call.title || "New session"}
          </Anchor>
        ) : (
          <Text c="dimmed" size="sm">
            Deleted
          </Text>
        )}
      </Table.Td>
      <Table.Td>{call.answer && ALLOWED[call.answer]}</Table.Td>
      <Table.Td>{OUTCOMES[call.outcome]}</Table.Td>
    </Table.Tr>
  )
}
