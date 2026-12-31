import { Alert, Anchor, Paper, Radio, Stack, Text } from "@mantine/core"
import { Link } from "react-router"

import { type Machine, request, useApi, useChange } from "../api"
import { Loaded, Page } from "../parts"
import { askOnce } from "../without-asking"
import type { Warning } from "../../../plugin/src/without-asking"

/** What someone wants for all sessions that they start from now on. */
export function NewSessions() {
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
    <Page
      title="How your new sessions work"
      about="A session begins with this when it starts, wherever you start it. You can choose something else for each one, and change it later there."
    >
      <Loaded query={wanted}>
        {({ withoutAsking }) => (
          <Paper withBorder p="lg">
            <Stack>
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
            </Stack>
          </Paper>
        )}
      </Loaded>
      <Text size="sm" c="dimmed">
        The agents of a{" "}
        <Anchor component={Link} to="/plans" size="sm">
          plan for several agents
        </Anchor>{" "}
        begin with this too, and you see it for each of them before you approve the plan.
      </Text>
    </Page>
  )
}
