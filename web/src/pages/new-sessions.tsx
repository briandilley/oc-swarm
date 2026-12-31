import { Alert, Anchor, Paper, Radio, Select, Stack, Text, Title } from "@mantine/core"
import { Link } from "react-router"

import { type Machine, request, useApi, useChange } from "../api"
import { Loaded, Page } from "../parts"
import { askOnce } from "../without-asking"
import type { Warning } from "../../../plugin/src/without-asking"

/** What someone wants for all of their sessions. */
export function NewSessions() {
  return (
    <Page title="How your sessions work">
      <Begins />
      <LongWork />
    </Page>
  )
}

/** What someone wants for all sessions that they start from now on. */
function Begins() {
  const wanted = useApi<{ withoutAsking: boolean }>("/new-sessions")
  const machines = useApi<Machine[]>("/machines", 30)
  const change = useChange(
    (withoutAsking: boolean) =>
      askOnce("Let your new agents work without asking?", (read) =>
        request<{ unread: Warning[] }>("POST", "/new-sessions", { withoutAsking, read }),
      ),
    { quiet: true },
  )
  return (
    <Loaded query={wanted}>
      {({ withoutAsking }) => (
        <Paper withBorder p="lg">
          <Stack>
            <Title order={2} size="h4">
              New sessions
            </Title>
            <Text size="sm" c="dimmed">
              A session begins with this when it starts, wherever you start it. You can choose something else for each one, and
              change it later there.
            </Text>
            {change.error && (
              <Alert color="red" role="alert">
                {change.error.message}
              </Alert>
            )}
            <Radio.Group
              label="Commands"
              description="Changing this changes none of the sessions that you have."
              value={withoutAsking ? "without" : "ask"}
              onChange={(value) => change.mutate(value === "without")}
            >
              <Stack gap="xs" mt="xs">
                <Radio value="ask" label="Ask first" description="Each agent asks before each command" disabled={change.isPending} />
                <Radio
                  value="without"
                  label="Work without asking"
                  description="Each agent runs every command by itself"
                  disabled={change.isPending}
                />
              </Stack>
            </Radio.Group>
            {machines.data
              ?.filter(({ asksBecause }) => asksBecause)
              .map(({ id, name, asksBecause }) => (
                <Text key={id} size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
                  On {name}, new sessions still ask first. {asksBecause}
                </Text>
              ))}
            <Text size="sm" c="dimmed">
              The agents of a{" "}
              <Anchor component={Link} to="/plans" size="sm">
                plan for several agents
              </Anchor>{" "}
              begin with this too, and you see it for each of them before you approve the plan.
            </Text>
          </Stack>
        </Paper>
      )}
    </Loaded>
  )
}

const NEVER = "never"
const HOURS = [1, 2, 4, 8, 12, 24]
const after = (hours: number) => ({ value: `${hours}`, label: hours === 1 ? "After an hour" : `After ${hours} hours` })

/** When someone hears of an agent that works without them. */
function LongWork() {
  const wanted = useApi<{ hours: number | null }>("/long-work-hours")
  const change = useChange((hours: number | null) => request("POST", "/long-work-hours", { hours }), { quiet: true })
  return (
    <Loaded query={wanted}>
      {({ hours }) => {
        // Another program may have chosen one in between.
        const all = [...new Set([...HOURS, ...(hours ? [hours] : [])])].toSorted((one, other) => one - other)
        return (
          <Paper withBorder p="lg">
            <Stack>
              <Title order={2} size="h4">
                All sessions
              </Title>
              {change.error && (
                <Alert color="red" role="alert">
                  {change.error.message}
                </Alert>
              )}
              <Select
                label="Tell me when an agent works for long"
                description="Counts from your last prompt or answer, and not while the agent waits."
                data={[...all.map(after), { value: NEVER, label: "Never" }]}
                value={hours ? `${hours}` : NEVER}
                onChange={(value) => value && change.mutate(value === NEVER ? null : Number(value))}
                allowDeselect={false}
                disabled={change.isPending}
                maw={400}
              />
              <Text size="sm" c="dimmed">
                You hear of it in OpenCode and on your phone, and again each time that as many hours have passed. The agent goes on
                meanwhile.
              </Text>
            </Stack>
          </Paper>
        )
      }}
    </Loaded>
  )
}
