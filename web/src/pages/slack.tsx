import { Alert, Anchor, Badge, Button, Code, Group, List as MantineList, MultiSelect, PasswordInput, Radio, Select, Stack, Switch, Table, Text, Textarea } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { Link } from "react-router"

import {
  type AgentModels,
  type AiConnection,
  request,
  type SlackBot,
  type SlackBotPage as Shown,
  type SlackChannel,
  type SlackPerson,
  useApi,
  useChange,
} from "../api"
import { confirm, Empty, List, Loaded, openForm, Page, Section, Setting, ToCopy } from "../parts"
import { AddForm, find } from "./ai"
import { ModelField } from "./sessions"
import { Code as GitHub, Repositories } from "./slack-code"
import { Limit, Own } from "./slack-limits"

const NEW_APP = "https://api.slack.com/apps?new_app=1"
const CONNECTIONS = "/slack-bot/ai-connections"

/** The bot that people mention in Slack, and what it may use. */
export function SlackBotPage() {
  const shown = useApi<Shown>("/slack-bot", 5)
  return (
    <Page
      title="Slack bot"
      about="People mention it in a Slack channel, and an agent answers in the thread. They need no account here, and no VPN."
    >
      <Loaded query={shown}>
        {({ bot, machines, manifest }) => (
          <>
            {bot ? <Connected bot={bot} machines={machines} /> : <Connect manifest={manifest} />}
            <Section title="Who can do what">
              <MantineList size="sm" spacing="xs">
                <MantineList.Item>
                  Everyone in a channel that you turn on can read its answers. They can also give it work and stop it,
                  unless you choose certain people. Channels with guests, or shared with another workspace, don't work.
                </MantineList.Item>
                <MantineList.Item>
                  Each thread has a sandbox of its own. Agents run commands there without asking, unless you choose
                  something else under Commands.
                </MantineList.Item>
                <MantineList.Item>
                  It uses only what you give it here, and never anyone's own AI or Git connections. The login for GitHub
                  stays on the server, and never gets into a sandbox.
                </MantineList.Item>
                <MantineList.Item>
                  Whatever people write to it, and everything in its thread, goes to the AI service that you choose.
                </MantineList.Item>
                <MantineList.Item>
                  A thread that nobody uses for 7 days loses its sandbox. The bot says so there a day before.
                </MantineList.Item>
              </MantineList>
            </Section>
          </>
        )}
      </Loaded>
    </Page>
  )
}

function Connect({ manifest }: { manifest: unknown }) {
  return (
    <>
      <Section title="1. Create the app in Slack">
        <Stack>
          <MantineList type="ordered" size="sm" spacing="xs">
            <MantineList.Item>
              Open{" "}
              <Anchor href={NEW_APP} target="_blank" rel="noreferrer" inherit>
                Slack's page for new apps
              </Anchor>
              , choose "From a manifest" and then your workspace.
            </MantineList.Item>
            <MantineList.Item>Choose JSON there, and replace everything with the text below. Then create the app.</MantineList.Item>
            <MantineList.Item>
              Under "Basic Information", go to "App-Level Tokens" and generate one with the scope{" "}
              <Code>connections:write</Code>. It begins with <Code>xapp-</Code>.
            </MantineList.Item>
            <MantineList.Item>
              Under "Install App", install it. Your workspace may have to approve that. Then copy the "Bot User OAuth
              Token". It begins with <Code>xoxb-</Code>.
            </MantineList.Item>
          </MantineList>
          <ToCopy label="App manifest" value={JSON.stringify(manifest, null, 2)} />
        </Stack>
      </Section>
      <Section title="2. Connect it here" about="The server connects to Slack by itself, so it doesn't have to be reachable from the internet.">
        <Tokens bot={null} />
      </Section>
    </>
  )
}

function Tokens({ bot }: { bot: SlackBot | null }) {
  const [appToken, setAppToken] = useState("")
  const [botToken, setBotToken] = useState("")
  const save = useChange(() => request(bot ? "PATCH" : "POST", "/slack-bot", { appToken, botToken }), {
    quiet: true,
    done: () => modals.closeAll(),
  })
  const keeps = bot?.hasTokens
  const field = {
    required: !keeps,
    withAsterisk: false,
    description: keeps ? "Leave it empty to keep the saved one" : undefined,
    // Not a password of this site, so browsers shouldn't offer or save one.
    autoComplete: "new-password",
  }
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack maw={560}>
        <PasswordInput {...field} label="App-level token" placeholder="xapp-…" value={appToken} onChange={(event) => setAppToken(event.currentTarget.value)} />
        <PasswordInput {...field} label="Bot token" placeholder="xoxb-…" value={botToken} onChange={(event) => setBotToken(event.currentTarget.value)} />
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            {bot ? "Save" : "Connect"}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

function Connected({ bot, machines }: { bot: SlackBot; machines: Shown["machines"] }) {
  const remove = useChange(() => request("DELETE", "/slack-bot"))
  const { connected, problem } = bot.state
  return (
    <>
      {!bot.hasTokens && (
        <Alert color="red" title="The tokens are missing">
          The bot can't connect to Slack. The server's encryption key was replaced, and the tokens were lost with it.
          Press "Change tokens" and enter both again. Its AI connections with a key are gone too.
        </Alert>
      )}
      {problem && (
        <Alert color="red" title="It can't connect to Slack">
          {problem}
        </Alert>
      )}
      <Section
        title={bot.teamName}
        action={
          <Button size="xs" variant="default" onClick={() => openForm("Change tokens", <Tokens bot={bot} />)}>
            Change tokens
          </Button>
        }
      >
        <Setting title="Connection to Slack" about="It connects again by itself if it was interrupted.">
          <Badge variant="light" color={connected ? "green" : "gray"}>
            {connected ? "Connected" : "Not connected"}
          </Badge>
        </Setting>
        <Setting title="Remove" about="Ends its work and deletes its threads' sandboxes, its AI connections and its tokens here.">
          <Button
            size="xs"
            color="red"
            variant="light"
            loading={remove.isPending}
            onClick={() =>
              confirm({
                title: "Remove the bot?",
                text: "Agents that work for a thread stop, and all of their files are deleted. What they wrote in Slack stays there. The app stays in Slack too, until you delete it there.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
      <Machine bot={bot} machines={machines} />
      <Model bot={bot} />
      <GitHub bot={bot} />
      <Channels bot={bot} />
      <People key={JSON.stringify([bot.workFor, bot.allowFor])} bot={bot} />
      <Limit key={bot.dailyTokens} bot={bot} />
      <Commands key={JSON.stringify([bot.commands, bot.allowedCommands])} bot={bot} />
    </>
  )
}

function Machine({ bot, machines }: { bot: SlackBot; machines: Shown["machines"] }) {
  const choose = useChange((machineId: string) => request("PUT", "/slack-bot/machine", { machineId }))
  const unfit = machines.filter(({ problem }) => problem)
  return (
    <Section
      title="Machine"
      about="Where its sandboxes run. It gets access to the machine, and room for 50 sandboxes with 5 running at once. You can change that under Hosts."
    >
      <Stack>
        {bot.machineProblem && (
          <Alert color="red" title="The bot can't use this machine">
            {bot.machineProblem}
          </Alert>
        )}
        <Select
          aria-label="Machine"
          placeholder="Choose one"
          maw={400}
          data={machines.map(({ id, name, problem }) => ({ value: id, label: name, disabled: problem !== null }))}
          value={choose.isPending ? choose.variables : bot.machineId}
          onChange={(id) => id && choose.mutate(id)}
          disabled={choose.isPending}
          allowDeselect={false}
        />
        {unfit.length > 0 && (
          <MantineList size="sm" c="dimmed">
            {unfit.map(({ id, name, problem }) => (
              <MantineList.Item key={id}>
                {name}: {problem}
              </MantineList.Item>
            ))}
          </MantineList>
        )}
      </Stack>
    </Section>
  )
}

export type Choice = { id: string; model: string }
type Models = { own: AiConnection[]; shared: AgentModels | null }

export const useModels = () => useApi<Models>(CONNECTIONS, 30)

export function ModelChoice(props: Models & { value: { id: string | null; model: string }; change: (choice: Choice) => void }) {
  const { own, shared, change } = props
  const { id, model } = props.value
  return (
    <>
      <Select
        label="AI connection"
        placeholder="Choose one"
        data={[
          ...own.map(({ id, name }) => ({ value: id, label: name })),
          ...(shared ? [{ value: shared.id, label: "Shared local models" }] : []),
        ]}
        value={id}
        onChange={(id) => id && change({ id, model: "" })}
        allowDeselect={false}
      />
      {id && (
        <ModelField
          key={id}
          path={CONNECTIONS}
          connection={id}
          shared={shared?.id === id}
          value={model}
          change={(model) => change({ id, model })}
        />
      )}
    </>
  )
}

function Model({ bot }: { bot: SlackBot }) {
  const all = useModels()
  const [draft, setDraft] = useState<Choice>()
  const save = useChange(({ id, model }: Choice) => request("PUT", "/slack-bot/model", { aiConnectionId: id, model }), {
    done: () => setDraft(undefined),
  })
  const add = () => openForm("Add an AI connection", <AddForm path={CONNECTIONS} added={(id) => setDraft({ id, model: "" })} />)
  const { id, model } = draft ?? { id: bot.aiConnectionId, model: bot.model }
  return (
    <Section
      title="Model"
      about="All threads use it, from their next message on."
      action={
        <Button size="xs" variant="default" onClick={add}>
          Add connection
        </Button>
      }
    >
      <Loaded query={all}>
        {({ own, shared }) => (
          <Stack>
            <Text size="sm">
              The bot needs an API key of its own, or a model that you share with it under{" "}
              <Anchor component={Link} to="/shared-models" inherit>
                Shared models
              </Anchor>
              . It is called "Slack bot" there, and also gets what you share with everyone.
            </Text>
            {(own.length > 0 || shared) && (
              <form
                onSubmit={(event) => {
                  event.preventDefault()
                  if (id) save.mutate({ id, model })
                }}
              >
                <Stack maw={400}>
                  <ModelChoice own={own} shared={shared} value={{ id, model }} change={setDraft} />
                  <Group justify="flex-end">
                    <Button type="submit" size="xs" loading={save.isPending} disabled={!draft || !model.trim()}>
                      Save model
                    </Button>
                  </Group>
                </Stack>
              </form>
            )}
            {own.length > 0 && (
              <List head={["Name", "Service", ""]}>
                {own.map((one) => (
                  <Connection key={one.id} connection={one} />
                ))}
              </List>
            )}
          </Stack>
        )}
      </Loaded>
    </Section>
  )
}

function Connection({ connection }: { connection: AiConnection }) {
  const { id, name, provider, address } = connection
  const disconnect = useChange(() => request<{ maybeOn: string[] }>("DELETE", `${CONNECTIONS}/${id}`), {
    done: ({ maybeOn }) => {
      if (maybeOn.length)
        modals.open({
          title: `${name} may still be in use`,
          children: (
            <Text size="sm" role="alert">
              Nothing new can use it, but it may still be on: {maybeOn.join(", ")}. To end that now, revoke the key at
              its service.
            </Text>
          ),
        })
    },
  })
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{address ?? find(provider)?.label}</Table.Td>
      <Table.Td>
        <Group justify="flex-end">
          <Button
            size="xs"
            variant="default"
            aria-label={`Disconnect ${name}`}
            loading={disconnect.isPending}
            onClick={() =>
              confirm({
                title: `Disconnect ${name}?`,
                text: "Agents of the bot that use it stop. Channels that have it as their own model wait until you choose another. This deletes the key here. It keeps working elsewhere until you also revoke it at its service.",
                action: "Disconnect",
                run: () => disconnect.mutate(),
              })
            }
          >
            Disconnect
          </Button>
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}

function Channels({ bot }: { bot: SlackBot }) {
  const found = useApi<SlackChannel[]>(bot.hasTokens ? "/slack-bot/channels" : undefined, 60)
  // Those that the bot was removed from can still be turned off.
  const gone = bot.channels.filter(({ id }) => !found.data?.some((one) => one.id === id))
  const all = [
    ...(found.data ?? []),
    ...gone.map((one) => ({ ...one, on: true, problem: found.data ? "The bot isn't in this channel any more." : null })),
  ]
  return (
    <Section
      title="Channels"
      about="It answers only where you turn it on. To add a channel to this list, write /invite @swarm there in Slack."
      action={
        <Button size="xs" variant="default" loading={found.isFetching} onClick={() => found.refetch()}>
          Look again
        </Button>
      }
    >
      <Stack gap="md">
        {/* Without an answer from Slack, those that are on can still be turned off. */}
        {all.map((channel) => (
          <Channel
            key={channel.id}
            channel={channel}
            bot={bot}
          />
        ))}
        {!bot.hasTokens ? <Empty>Enter the tokens first.</Empty> : <Loaded query={found}>{() => all.length === 0 && <Empty>The bot isn't in any channel yet.</Empty>}</Loaded>}
      </Stack>
    </Section>
  )
}

function Channel({ channel, bot }: { channel: SlackChannel; bot: SlackBot }) {
  const { id, name, on, problem } = channel
  const has = bot.channels.find((one) => one.id === id)
  const change = useChange((on: boolean) => request(on ? "PUT" : "DELETE", `/slack-bot/channels/${id}`))
  const turn = (on: boolean) =>
    on
      ? change.mutate(true)
      : confirm({
          title: `Turn the bot off in #${name}?`,
          text: "Agents that work for a thread there stop. The channel keeps its own settings, but not its repositories.",
          action: "Turn off",
          run: () => change.mutate(false),
        })
  return (
    <Stack gap={6}>
      <Switch
        label={`#${name}`}
        description={problem}
        checked={on}
        disabled={change.isPending || (problem !== null && !on)}
        onChange={(event) => turn(event.currentTarget.checked)}
        styles={{ label: { overflowWrap: "anywhere" } }}
      />
      {on && has && bot.github && <Repositories channel={channel} chosen={has.repositories} />}
      {on && has?.chosen && <Own bot={bot} channel={has} chosen={has.chosen} />}
    </Stack>
  )
}

/** Who may do something. Null is everyone in the channel. */
type Who = string[] | null

function People({ bot }: { bot: SlackBot }) {
  const [workFor, setWorkFor] = useState<Who>(bot.workFor)
  const [allowFor, setAllowFor] = useState<Who>(bot.allowFor)
  const needsNames = workFor !== null || allowFor !== null
  const people = useApi<SlackPerson[]>(bot.hasTokens && needsNames ? "/slack-bot/people" : undefined)
  const save = useChange(() => request("PUT", "/slack-bot/people", { workFor, allowFor }), { quiet: true })
  const isSame = JSON.stringify([workFor, allowFor]) === JSON.stringify([bot.workFor, bot.allowFor])
  const isEmpty = workFor?.length === 0 || allowFor?.length === 0
  return (
    <Section title="People" about="They still have to be in the channel.">
      <form
        onSubmit={(event) => {
          event.preventDefault()
          save.mutate()
        }}
      >
        <Stack maw={560}>
          <WhoField label="Give it work and stop it" who={workFor} change={setWorkFor} people={people.data} />
          <WhoField label="Allow commands and merges, if it asks" who={allowFor} change={setAllowFor} people={people.data} />
          {(people.error ?? save.error) && (
            <Alert color="red" role="alert">
              {(people.error ?? save.error)?.message}
            </Alert>
          )}
          <Group justify="flex-end">
            <Button type="submit" size="xs" loading={save.isPending} disabled={isSame || isEmpty}>
              Save people
            </Button>
          </Group>
        </Stack>
      </form>
    </Section>
  )
}

export function WhoField(props: { label: string; who: Who; change: (who: Who) => void; people?: SlackPerson[] }) {
  const { label, who, change, people = [] } = props
  // Several can have the same name.
  const isTwice = (name: string) => people.filter((one) => one.name === name).length > 1
  const known = people.map(({ id, name }) => ({ value: id, label: !name || isTwice(name) ? `${name} (${id})`.trim() : name }))
  // Someone may have left the workspace, or the names aren't here yet.
  const unknown = (who ?? []).filter((id) => !people.some((one) => one.id === id)).map((id) => ({ value: id, label: id }))
  return (
    <Stack gap="xs">
      <Radio.Group label={label} value={who ? "certain" : "everyone"} onChange={(value) => change(value === "certain" ? [] : null)}>
        <Stack gap={6} mt={6}>
          <Radio value="everyone" label="Everyone in the channel" />
          <Radio value="certain" label="Certain people" />
        </Stack>
      </Radio.Group>
      {who && (
        <MultiSelect
          aria-label={`${label}: certain people`}
          placeholder={who.length ? undefined : "Choose people in Slack"}
          data={[...known, ...unknown]}
          value={who}
          onChange={change}
          searchable
          limit={50}
          maxValues={100}
          nothingFoundMessage="Nobody found"
        />
      )}
    </Stack>
  )
}

function Commands({ bot }: { bot: SlackBot }) {
  const [commands, setCommands] = useState(bot.commands)
  const [list, setList] = useState(bot.allowedCommands.join("\n"))
  // Nobody sees the list otherwise, so it can't be wrong then.
  const allowedCommands = commands === "listed" ? list.split("\n") : bot.allowedCommands
  const save = useChange(() => request("PUT", "/slack-bot/commands", { commands, allowedCommands }), { quiet: true })
  const isSame = commands === bot.commands && list === bot.allowedCommands.join("\n")
  return (
    <Section
      title="Commands"
      about="Whether someone in the thread has to allow what an agent types into its terminal. What it may reach is decided by its machine, not here."
    >
      <form
        onSubmit={(event) => {
          event.preventDefault()
          save.mutate()
        }}
      >
        <Stack maw={560}>
          <CommandsField commands={commands} change={setCommands} list={list} changeList={setList} />
          {save.error && (
            <Alert color="red" role="alert">
              {save.error.message}
            </Alert>
          )}
          <Group justify="flex-end">
            <Button type="submit" size="xs" loading={save.isPending} disabled={isSame}>
              Save commands
            </Button>
          </Group>
        </Stack>
      </form>
    </Section>
  )
}

export function CommandsField(props: {
  commands: SlackBot["commands"]
  change: (commands: SlackBot["commands"]) => void
  list: string
  changeList: (list: string) => void
  /** Where nothing above says it. */
  label?: string
}) {
  const { commands, change, list, changeList, label } = props
  return (
    <>
      <Radio.Group label={label} aria-label={label ? undefined : "Commands"} value={commands} onChange={(value) => change(value as SlackBot["commands"])}>
        <Stack gap="xs">
          <Radio value="never" label="Never ask" description="Agents run any command in their sandbox." />
          <Radio value="listed" label="Ask outside a list" description="Commands on your list run at once. The thread is asked about others." />
          <Radio value="always" label="Always ask" description="The thread is asked about each command." />
        </Stack>
      </Radio.Group>
      {commands === "listed" && (
        <Textarea
          label="Commands that need nobody"
          description="One on each line, such as npm test. It also covers what comes after it, such as npm test -- --watch. The list saves clicks, but doesn't protect: npm test runs whatever the files say."
          value={list}
          onChange={(event) => changeList(event.currentTarget.value)}
          styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
          autosize
          minRows={3}
          maxRows={12}
        />
      )}
    </>
  )
}
