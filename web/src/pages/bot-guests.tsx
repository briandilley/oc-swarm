import { Alert, Button, Group, List as MantineList, Loader, Select, Switch, Table, Text } from "@mantine/core"
import { useDebouncedValue } from "@mantine/hooks"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { amount } from "../../../plugin/src/used"
import { type Bot, type BotChannel, type BotGuest, type BotRights, request, useApi, useChange } from "../api"
import { confirm, List, openForm, Section } from "../parts"
import { OfChannel } from "./bot-github"
import { Account, Form, TokensField } from "./bots"

const KINDS = { person: "Person", channel: "Everyone in this channel", role: "Everyone with this role" }
const shown = ({ kind, name }: Pick<BotGuest, "kind" | "name">) => (kind === "channel" ? `#${name}` : kind === "role" ? `@${name}` : name)

/** Who may talk to a bot. The server looks at this again for each message. */
export function Guests({ bot }: { bot: Bot }) {
  const { guests, serviceName, ownerAccountName } = bot
  return (
    <Section
      title="Who may talk to it"
      about={`In a channel, they mention it, and it answers in the thread. You and people whom you add by name can also write to it directly.`}
      action={
        <Group gap="xs">
          <Button size="xs" variant="default" onClick={() => openForm("Add a person", <AddPerson bot={bot} />)}>
            Add person
          </Button>
          <Button size="xs" variant="default" onClick={() => openForm("Add a channel", <AddChannel bot={bot} />)}>
            Add channel
          </Button>
          {bot.service === "discord" && (
            <Button size="xs" variant="default" onClick={() => openForm("Add a role", <AddRole bot={bot} />)}>
              Add role
            </Button>
          )}
        </Group>
      }
    >
      <List head={["Name", "Who", "May also", ""]} minWidth={600}>
        <Table.Tr>
          <Table.Td style={{ overflowWrap: "anywhere" }}>{ownerAccountName || bot.ownerAccount}</Table.Td>
          <Table.Td>You</Table.Td>
          <Table.Td>Everything</Table.Td>
          <Table.Td ta="right">
            <Button size="xs" variant="default" onClick={() => openForm(`Your account in ${serviceName}`, <OtherAccount bot={bot} />)}>
              Change
            </Button>
          </Table.Td>
        </Table.Tr>
        {guests.map((guest) => (
          <Guest key={`${guest.kind} ${guest.id}`} bot={bot} guest={guest} />
        ))}
      </List>
      <Text size="sm" c="dimmed" mt="md">
        Whatever they write to it, and everything in its threads, goes to the AI service that you chose.{" "}
        {bot.service === "discord"
          ? "Other bots, and people who haven't accepted your server's rules yet, can't give it work. But whoever can read a channel can read along."
          : "Guests of your workspace and other bots can't give it work, but guests in a channel can read along."}
      </Text>
    </Section>
  )
}

/** The page behind this has the newest state, but a dialog doesn't get it. */
function OtherAccount({ bot }: { bot: Bot }) {
  const now = useApi<Bot>(`/bots/${bot.id}`, 2)
  return <Account bot={now.data ?? bot} done={() => modals.closeAll()} />
}

const pathOf = (bot: Bot, { kind, id }: Pick<BotGuest, "kind" | "id">) => `/bots/${bot.id}/guests/${kind}/${id}`
const rightsOf = ({ mayAllow, mayMerge, dailyTokens, ownRepositories }: BotRights): BotRights => ({ mayAllow, mayMerge, dailyTokens, ownRepositories })

function Guest({ bot, guest }: { bot: Bot; guest: BotGuest }) {
  const name = shown(guest)
  const remove = useChange(() => request("DELETE", pathOf(bot, guest)))
  const also = [
    guest.mayAllow && "allow commands",
    guest.mayMerge && "merge",
    guest.ownRepositories && bot.github && `use ${guest.repositories.length} of ${bot.repositories.length} repositories`,
    guest.dailyTokens !== null && `use ${amount(guest.dailyTokens)} tokens a day`,
  ].filter(Boolean)
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td>
        {KINDS[guest.kind]}
        {guest.kind === "channel" && (
          <Text size="sm" c="dimmed">
            {amount(guest.tokens ?? 0)} tokens today
          </Text>
        )}
      </Table.Td>
      <Table.Td>{also.length ? also.join(", ") : "–"}</Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          <Button size="xs" variant="default" aria-label={`Change ${name}`} onClick={() => openForm(name, <Rights bot={bot} guest={guest} />)}>
            Change
          </Button>
          <Button
            size="xs"
            variant="default"
            aria-label={`Remove ${name}`}
            loading={remove.isPending}
            onClick={() =>
              confirm({
                title: `Remove ${name}?`,
                text:
                  "The bot doesn't listen to them any more, and what it does for them right now stops, except in threads where someone else wrote after them." +
                  (guest.ownRepositories && bot.github
                    ? " You and people whom you added by name can still ask it there. It can then use all of its repositories in this channel, and not only those that you chose for it."
                    : ""),
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}

function Rights({ bot, guest }: { bot: Bot; guest: BotGuest }) {
  const [rights, setRights] = useState(rightsOf(guest))
  const [repositories, setRepositories] = useState(guest.repositories)
  const save = useChange(
    async () => {
      // Before the channel only has these, so that it never has more than its owner chose.
      if (rights.ownRepositories) await request("PUT", `/bots/${bot.id}/channels/${guest.id}/repositories`, { repositories })
      await request("PUT", pathOf(bot, guest), rights)
    },
    { quiet: true, done: () => modals.closeAll() },
  )
  const change = (some: Partial<BotRights>) => setRights((before) => ({ ...before, ...some }))
  return (
    <Form save={() => save.mutate()} saving={save.isPending} error={save.error} button="Save">
      <Switch
        label="Allow commands"
        description="If its agents ask before they run something, they can answer."
        checked={rights.mayAllow}
        onChange={(event) => change({ mayAllow: event.currentTarget.checked })}
      />
      {(bot.code === "merge" || rights.mayMerge) && (
        <Switch
          label="Merge"
          description="If its agents ask to merge a pull request, they can press Merge, also without access at GitHub."
          checked={rights.mayMerge}
          onChange={(event) => change({ mayMerge: event.currentTarget.checked })}
        />
      )}
      {guest.kind === "channel" && bot.repositories.length > 0 && (
        <OfChannel
          bot={bot}
          own={rights.ownRepositories}
          chosen={repositories}
          change={(ownRepositories, chosen) => {
            change({ ownRepositories })
            setRepositories(chosen)
          }}
        />
      )}
      {guest.kind === "channel" && (
        <TokensField
          label="Tokens in a day"
          description="Of the bot's own limit. Without one, only that counts."
          value={rights.dailyTokens}
          change={(dailyTokens) => change({ dailyTokens })}
        />
      )}
    </Form>
  )
}

const NONE: BotRights = { mayAllow: false, mayMerge: false, dailyTokens: null, ownRepositories: false }

function AddPerson({ bot }: { bot: Bot }) {
  const [search, setSearch] = useState("")
  const [name] = useDebouncedValue(search.trim(), 300)
  const [chosen, setChosen] = useState<{ id: string; name: string }>()
  const found = useApi<{ id: string; name: string }[]>(`/bots/${bot.id}/people?name=${encodeURIComponent(name)}`)
  const known = (found.data ?? []).filter(({ id }) => id !== bot.ownerAccount && !bot.guests.some((one) => one.kind === "person" && one.id === id))
  // What they chose stays while they look for something else.
  const all = chosen && !known.some(({ id }) => id === chosen.id) ? [chosen, ...known] : known
  // Several can have the same name.
  const isTwice = (name: string) => all.filter((one) => one.name === name).length > 1
  const add = useChange(() => request("PUT", `/bots/${bot.id}/guests/person/${chosen?.id}`, NONE), { quiet: true, done: () => modals.closeAll() })
  return (
    <Form save={() => add.mutate()} saving={add.isPending} error={add.error ?? found.error} button="Add" disabled={!chosen}>
      <Text size="sm">They can give it work in every channel that it is in, and in direct messages. You pay for what they use.</Text>
      <Select
        label="Person"
        placeholder={bot.service === "discord" ? "How their name begins" : "Search by name"}
        data={all.map(({ id, name }) => ({ value: id, label: !name || isTwice(name) ? `${name} (${id})`.trim() : name }))}
        value={chosen?.id ?? null}
        onChange={(id) => setChosen(all.find((one) => one.id === id))}
        searchable
        searchValue={search}
        onSearchChange={setSearch}
        filter={({ options }) => options}
        rightSection={found.isFetching && <Loader size="xs" aria-label="Loading" />}
        nothingFoundMessage={found.isFetching ? "Looking…" : "Nobody found"}
      />
    </Form>
  )
}

function AddChannel({ bot }: { bot: Bot }) {
  const path = `/bots/${bot.id}/channels`
  const all = useApi<{ id: string; name: string }[]>(path)
  const [id, setId] = useState<string | null>(null)
  // Everything that they should know before they add it.
  const about = useApi<BotChannel>(id ? `${path}/${id}` : undefined)
  const add = useChange(() => request("PUT", `/bots/${bot.id}/guests/channel/${id}`, NONE), { quiet: true, done: () => modals.closeAll() })
  const known = about.data?.id === id ? about.data : undefined
  const others = (all.data ?? []).filter(({ id }) => !bot.guests.some((one) => one.kind === "channel" && one.id === id))
  return (
    <Form save={() => add.mutate()} saving={add.isPending} error={add.error ?? all.error ?? about.error} button="Add" disabled={!known || known.problem !== null}>
      <Text size="sm">
        {bot.service === "discord" ? (
          "Everyone who can write there can give it work. If the channel is private, first add the bot's role to it in Discord."
        ) : (
          <>
            Everyone there can give it work, except guests. First invite it to the channel in {bot.serviceName}, with{" "}
            <b>/invite</b> and its name.
          </>
        )}
      </Text>
      <Select
        label="Channel"
        placeholder="Choose one"
        data={others.map(({ id, name }) => ({ value: id, label: `#${name}` }))}
        value={id}
        onChange={setId}
        searchable
        rightSection={(all.isFetching || (id && !known && !about.error)) && <Loader size="xs" aria-label="Loading" />}
        nothingFoundMessage={bot.service === "discord" ? "It can't see any other channel" : "It isn't in any other channel"}
      />
      {known?.problem && <Alert color="red">{known.problem}</Alert>}
      {known && !known.problem && (
        <Alert color="yellow" title="Before you add it">
          <MantineList size="sm" spacing="xs">
            {known.warnings.map((warning) => (
              <MantineList.Item key={warning}>{warning}</MantineList.Item>
            ))}
            <MantineList.Item>Its answers can have what is in your repositories, and everyone in the channel reads them.</MantineList.Item>
            <MantineList.Item>What people write in its threads goes to the AI service that you chose.</MantineList.Item>
          </MantineList>
        </Alert>
      )}
    </Form>
  )
}

/** Only for services that have roles. */
function AddRole({ bot }: { bot: Bot }) {
  const all = useApi<{ id: string; name: string }[]>(`/bots/${bot.id}/roles`)
  const [id, setId] = useState<string | null>(null)
  const add = useChange(() => request("PUT", `/bots/${bot.id}/guests/role/${id}`, NONE), { quiet: true, done: () => modals.closeAll() })
  const others = (all.data ?? []).filter(({ id }) => !bot.guests.some((one) => one.kind === "role" && one.id === id))
  // Several can have the same name.
  const isTwice = (name: string) => others.filter((one) => one.name === name).length > 1
  return (
    <Form save={() => add.mutate()} saving={add.isPending} error={add.error ?? all.error} button="Add" disabled={!id}>
      <Text size="sm">
        Everyone with this role can give it work in every channel that it is in, but not in direct messages. You pay for what they use.
      </Text>
      <Select
        label="Role"
        placeholder="Choose one"
        data={others.map(({ id, name }) => ({ value: id, label: isTwice(name) ? `@${name} (${id})` : `@${name}` }))}
        value={id}
        onChange={setId}
        searchable
        rightSection={all.isFetching && <Loader size="xs" aria-label="Loading" />}
        nothingFoundMessage="There is no other role"
      />
      <Alert color="yellow" title="Before you add it">
        Whoever may give this role in {bot.serviceName} decides who can use your bot. If someone loses the role, what the bot does
        for them stops within a minute.
      </Alert>
    </Form>
  )
}
