import { Badge, Button, Group, Table } from "@mantine/core"

import { amount } from "../../../plugin/src/used"
import { type AnyBot, request, useApi, useChange } from "../api"
import { confirm, Empty, List, Loaded, Page } from "../parts"
import { labelOf } from "./bots"

/** For administrators, who only see that a bot is there and how much it uses. */
export function AllBots() {
  const bots = useApi<AnyBot[]>("/all-bots", 30)
  return (
    <Page
      title="All bots"
      up={[{ to: "/people", label: "People" }]}
      about="Bots of everyone here. Only their owners see what they are told and where they answer. Tokens are for days that are over. Each bot that works takes about 1 GB of memory on its host for its agents, besides its sandboxes."
    >
      <Loaded query={bots}>
        {(all) =>
          all.length === 0 ? (
            <Empty>Nobody has a bot yet. On someone's page, you can let them have some.</Empty>
          ) : (
            <List head={["Name", "Owner", "Service", "Machine", "Tokens in 30 days", "Status", ""]} minWidth={860}>
              {all.map((bot) => (
                <Row key={bot.id} bot={bot} />
              ))}
            </List>
          )
        }
      </Loaded>
    </Page>
  )
}

function Row({ bot }: { bot: AnyBot }) {
  const { id, name, owner, stopped, allowed } = bot
  const called = owner ? `${name} of ${owner}` : name
  const setStopped = useChange((stopped: boolean) => request("PUT", `/all-bots/${id}/stopped`, { stopped }))
  const remove = useChange(() => request("DELETE", `/all-bots/${id}`))
  const [label, color] = stopped ? ["Stopped", "red"] : !owner ? ["Has no owner", "gray"] : allowed ? ["May work", "green"] : ["Owner may not have bots", "gray"]
  const stop = () =>
    confirm({
      title: `Stop ${called}?`,
      text: "Its agents stop at once, and it answers nobody until an administrator lets it work again. It keeps its files and settings.",
      action: "Stop",
      run: () => setStopped.mutate(true),
    })
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{owner ?? "Removed"}</Table.Td>
      <Table.Td>{labelOf(bot.service)}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{bot.machine ?? "–"}</Table.Td>
      <Table.Td>{amount(bot.tokens)}</Table.Td>
      <Table.Td>
        <Badge variant="light" color={color}>
          {label}
        </Badge>
      </Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          {(owner || stopped) && (
            <Button
              size="xs"
              variant="default"
              loading={setStopped.isPending}
              aria-label={stopped ? `Let ${called} work again` : `Stop ${called}`}
              onClick={() => (stopped ? setStopped.mutate(false) : stop())}
            >
              {stopped ? "Let it work" : "Stop"}
            </Button>
          )}
          <Button
            size="xs"
            variant="default"
            loading={remove.isPending}
            aria-label={`Delete ${called}`}
            onClick={() =>
              confirm({
                title: `Delete ${called}?`,
                text: "Its agents stop, and all of their files are deleted, with its AI connections and its tokens for the chat. This can't be undone.",
                action: "Delete",
                run: remove.mutate,
              })
            }
          >
            Delete
          </Button>
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}
