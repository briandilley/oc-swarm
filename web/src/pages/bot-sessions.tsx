import { Alert, Anchor, Table, Text } from "@mantine/core"
import { Link } from "react-router"

import { inLine, titleOf } from "../../../plugin/src/text"
import { type OfBots, useApi } from "../api"
import { List, When } from "../parts"
import { SessionState } from "./sessions"

/** The sessions of the person's bots, or of one. Nothing for people without any. */
export function BotSessions({ bot }: { bot?: string }) {
  const { data, error } = useApi<OfBots>(bot ? `/bots/sessions?bot=${bot}` : "/bots/sessions")
  if (error)
    return (
      <Alert color="red" role="alert">
        {error.message}
      </Alert>
    )
  if (!data?.hasBots) return null
  const all = data.sessions
  if (all.length === 0)
    return (
      <Text size="sm" c="dimmed">
        There are no sessions that you can open. Each thread gets one.
      </Text>
    )
  return (
    <List head={["Session", "Status", ...(bot ? [] : ["Bot"]), "Machine", "Last active"]} minWidth={600}>
      {all.map((session) => (
        <Table.Tr key={session.id}>
          <Table.Td style={{ overflowWrap: "anywhere" }}>
            <Anchor component={Link} to={`/sessions/${session.id}`}>
              {titleOf(session)}
            </Anchor>
            <Text size="xs" c="dimmed">
              {session.bot.direct ? `Direct message in ${session.bot.service}` : `Thread in ${session.bot.service}`}
            </Text>
          </Table.Td>
          <Table.Td>
            <SessionState session={session} />
          </Table.Td>
          {!bot && (
            <Table.Td style={{ overflowWrap: "anywhere" }}>
              <Anchor component={Link} to={`/bots/${session.bot.id}`}>
                {inLine(session.bot.name)}
              </Anchor>
            </Table.Td>
          )}
          <Table.Td>{session.machineName}</Table.Td>
          <Table.Td>
            <When at={session.activeAt} />
          </Table.Td>
        </Table.Tr>
      ))}
    </List>
  )
}
