import { Button, Group, Select, Table } from "@mantine/core"
import { type ReactNode, useState } from "react"

import { request, useChange } from "../api"
import { Empty, List, Section } from "../parts"

export type Grant = { holder: string; name: string }

const kind = (holder: string) => (holder === "everyone" ? "" : holder.startsWith("group") ? "Group" : "Person")

/** Who may use something. `path` is where to give and take access. */
export function WhoCanUse({
  path,
  about,
  access,
  choices,
  children,
}: {
  path: string
  about: string
  access: Grant[]
  choices: Grant[]
  children?: ReactNode
}) {
  const [chosen, setChosen] = useState<string | null>(null)
  const give = useChange((holder: string) => request("PUT", `${path}/access/${holder}`), {
    done: () => setChosen(null),
  })
  const take = useChange((holder: string) => request("DELETE", `${path}/access/${holder}`))
  const others = choices.filter((choice) => !access.some(({ holder }) => holder === choice.holder))
  const items = (what: string) =>
    others.filter(({ holder }) => kind(holder) === what).map(({ holder, name }) => ({ value: holder, label: name }))
  return (
    <Section title="Who can use it" about={about}>
      {access.length === 0 ? (
        <Empty>Nobody yet.</Empty>
      ) : (
        <List head={["Name", "Type", ""]}>
          {access.map(({ holder, name }) => (
            <Table.Tr key={holder}>
              <Table.Td>{name}</Table.Td>
              <Table.Td>{kind(holder)}</Table.Td>
              <Table.Td ta="right">
                <Button size="xs" variant="default" aria-label={`Remove ${name}`} onClick={() => take.mutate(holder)}>
                  Remove
                </Button>
              </Table.Td>
            </Table.Tr>
          ))}
        </List>
      )}
      <Group align="end" mt="md">
        <Select
          label="Person or group"
          placeholder="Choose who to add"
          data={[...items(""), { group: "People", items: items("Person") }, { group: "Groups", items: items("Group") }]}
          value={chosen}
          onChange={setChosen}
          searchable
          nothingFoundMessage="Nobody else to add"
          style={{ flex: 1 }}
        />
        <Button disabled={!chosen} loading={give.isPending} onClick={() => chosen && give.mutate(chosen)}>
          Give access
        </Button>
      </Group>
      {children}
    </Section>
  )
}
