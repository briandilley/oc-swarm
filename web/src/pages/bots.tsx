import { Alert, Anchor, Badge, Button, Code, Group, List as MantineList, NumberInput, PasswordInput, Radio, Select, Stack, Table, Text, Textarea, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { type ReactNode, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import { amount } from "../../../plugin/src/used"
import { type Bot, type BotCode, type BotListed, type BotService, client, Problem, request, useApi, useChange } from "../api"
import { confirm, Empty, List, Loaded, NameForm, openForm, Page, Section, Setting, ToCopy, When } from "../parts"
import { CameBack, GitHub } from "./bot-github"
import { Guests } from "./bot-guests"
import { Works } from "./bot-model"
import { BotSessions } from "./bot-sessions"

const SERVICES: { value: BotService; label: string }[] = [
  { value: "slack", label: "Slack" },
  { value: "discord", label: "Discord" },
]
export const labelOf = (service: BotService) => SERVICES.find((one) => one.value === service)?.label ?? service

/** What is left to do, in the order in which the page of a bot asks for it. */
const STEPS = {
  secrets: "Needs its app",
  account: "Needs your account",
  machine: "Needs a machine",
  model: "Needs a model",
}

export function Bots() {
  const bots = useApi<{ mayHaveBots: boolean; bots: BotListed[] }>("/bots", 5)
  const navigate = useNavigate()
  const add = () => openForm("New bot", <NewBot added={(id) => navigate(`/bots/${id}`)} />)
  return (
    <Page
      title="Bots"
      about="People give a bot of yours work in a chat, and its agents answer there. It has its own sandboxes and its own key for a model, and nobody who writes to it needs an account here."
      action={
        bots.data?.mayHaveBots && (
          <Button size="xs" onClick={add}>
            New bot
          </Button>
        )
      }
    >
      <CameBack to="/bots" />
      <Loaded query={bots}>
        {({ bots, mayHaveBots }) => (
          <>
            {!mayHaveBots && (
              <Alert color="yellow">You may not have bots any more, so yours are turned off. Ask an administrator.</Alert>
            )}
            {bots.length === 0 ? (
              <Empty>No bots yet.</Empty>
            ) : (
              <List head={["Name", "Service", "Status", "Tokens today"]} minWidth={560}>
                {bots.map((bot) => (
                  <Table.Tr key={bot.id}>
                    <Table.Td style={{ overflowWrap: "anywhere" }}>
                      <Anchor component={Link} to={`/bots/${bot.id}`} size="sm">
                        {bot.name}
                      </Anchor>
                    </Table.Td>
                    <Table.Td style={{ overflowWrap: "anywhere" }}>{[labelOf(bot.service), bot.homeName].filter(Boolean).join(", ")}</Table.Td>
                    <Table.Td>
                      <State bot={bot} />
                    </Table.Td>
                    <Table.Td>{amount(bot.tokens)}</Table.Td>
                  </Table.Tr>
                ))}
              </List>
            )}
          </>
        )}
      </Loaded>
    </Page>
  )
}

function State({ bot }: { bot: BotListed }) {
  const [label, color] = bot.turnedOff
    ? ["Turned off", "red"]
    : bot.missing
      ? [STEPS[bot.missing], "yellow"]
      : bot.problem || bot.trouble
        ? ["Has a problem", "red"]
        : bot.hint
          ? ["Needs a look", "yellow"]
          : bot.connected
            ? ["Works", "green"]
            : ["Not connected", "gray"]
  return (
    <Badge variant="light" color={color}>
      {label}
    </Badge>
  )
}

function NewBot({ added }: { added: (id: string) => void }) {
  const [name, setName] = useState("")
  const [service, setService] = useState<BotService>("slack")
  const save = useChange(() => request<{ id: string }>("POST", "/bots", { name, service }), {
    quiet: true,
    done: ({ id }) => {
      modals.closeAll()
      added(id)
    },
  })
  return (
    <Form save={() => save.mutate()} saving={save.isPending} error={save.error} button="Continue">
      <TextInput
        label="Name"
        description="People see it in the chat."
        placeholder="Fern"
        value={name}
        onChange={(event) => setName(event.currentTarget.value)}
        required
        maxLength={60}
        autoComplete="off"
        data-autofocus
      />
      <Radio.Group label="Where do people write to it?" value={service} onChange={(value) => setService(value as BotService)}>
        <Stack gap={6} mt={6}>
          {SERVICES.map(({ value, label }) => (
            <Radio key={value} value={value} label={label} />
          ))}
        </Stack>
      </Radio.Group>
    </Form>
  )
}

/** The page of a service where the owner of a bot can do what is missing. */
function Correct({ link }: { link: string | null | undefined }) {
  if (!link) return null
  return (
    <div>
      <Button component="a" href={link} target="_blank" rel="noreferrer" size="xs" variant="default" mt="sm">
        {link.includes("/oauth2/") ? "Add it to your server" : "Open its app in Discord"}
      </Button>
    </div>
  )
}

/** Fields with what went wrong, and a button below them. */
export function Form(props: { save: () => void; saving: boolean; error: Error | null; button: string; disabled?: boolean; children: ReactNode }) {
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        props.save()
      }}
    >
      <Stack maw={560}>
        {props.children}
        {props.error && (
          <Alert color="red" role="alert">
            {props.error.message}
            {props.error instanceof Problem && <Correct link={props.error.link} />}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={props.saving} disabled={props.disabled ?? false}>
            {props.button}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

/** Changes some of a bot, and leaves the rest as it is. */
export const useBotChange = <Input,>(bot: Bot, what: (input: Input) => object, quiet = false) =>
  useChange((input: Input) => request("PATCH", `/bots/${bot.id}`, what(input)), { quiet })

export function BotPage() {
  const id = useParams().id ?? ""
  const bot = useApi<Bot>(`/bots/${id}`, 3)
  return (
    <Loaded query={bot}>
      {(bot) => (
        <Page title={bot.name} up={[{ to: "/bots", label: "Bots" }]} about={`Your bot in ${bot.serviceName}`} action={<Rename bot={bot} />}>
          <CameBack to={`/bots/${bot.id}`} />
          <Problems bot={bot} />
          <Details bot={bot} />
          <Remove bot={bot} />
        </Page>
      )}
    </Loaded>
  )
}

/** Only what is next, until the bot can work for the first time. If something is missing later, the rest stays, because
 * its owner may want to take someone away right then. */
function Details({ bot }: { bot: Bot }) {
  const steps = [
    { done: bot.hasSecrets, show: <Connect bot={bot} /> },
    { done: bot.ownerAccount !== null, show: <Account bot={bot} /> },
    { done: bot.machineId !== null, show: <Machine bot={bot} /> },
    { done: bot.aiConnectionId !== null, show: <Works bot={bot} /> },
  ]
  const next = steps.findIndex(({ done }) => !done)
  const missing = steps[next]?.show
  const wasSetUp = bot.guests.length > 0 || bot.github !== null || bot.instructions !== "" || bot.dailyTokens !== null
  if (missing && !wasSetUp)
    return (
      <>
        <Text size="sm" c="dimmed">
          Step {next + 1} of {steps.length}
        </Text>
        {missing}
      </>
    )
  return (
    <>
      {missing}
      {bot.hasSecrets && <Now bot={bot} />}
      <Guests bot={bot} />
      <GitHub bot={bot} />
      <Instructions key={bot.instructions} bot={bot} />
      <Commands key={JSON.stringify([bot.commands, bot.allowedCommands])} bot={bot} />
      {next !== 3 && <Works bot={bot} />}
      {next !== 2 && <Machine bot={bot} />}
      <Limit key={bot.dailyTokens} bot={bot} />
      <Section title="Its sessions" about="You can read what its agents do, and write to them. The thread sees that.">
        <BotSessions bot={bot.id} />
      </Section>
    </>
  )
}

function Problems({ bot }: { bot: Bot }) {
  const { turnedOff, problem, link, hint, trouble, machineProblem, serviceName } = bot
  return (
    <>
      {turnedOff && (
        <Alert color="red" title="This bot is turned off">
          {turnedOff}
        </Alert>
      )}
      {problem && (
        <Alert color="red" title={`It can't connect to ${serviceName}`}>
          {problem}
          <Correct link={link} />
        </Alert>
      )}
      {hint && (
        <Alert color="yellow" title={`Look at this in ${serviceName}`}>
          {hint.why}
          <Correct link={hint.link} />
        </Alert>
      )}
      {machineProblem && (
        <Alert color="red" title="It can't use its machine">
          {machineProblem}
        </Alert>
      )}
      {trouble && trouble !== machineProblem && (
        <Alert color="yellow" title="It couldn't do something">
          {trouble}
        </Alert>
      )}
    </>
  )
}

const Rename = ({ bot }: { bot: Bot }) => (
  <Button
    size="xs"
    variant="default"
    onClick={() =>
      openForm(
        `Rename ${bot.name}`,
        <NameForm
          label="Name"
          description={`Only here. Change it in ${bot.serviceName} too, so that people see it there.`}
          button="Save"
          initial={bot.name}
          save={async (name) => {
            await request("PATCH", `/bots/${bot.id}`, { name })
            modals.closeAll()
            await client.invalidateQueries()
          }}
        />,
      )
    }
  >
    Rename
  </Button>
)

function Connect({ bot }: { bot: Bot }) {
  return (
    <>
      <Section title={`Create its app in ${bot.serviceName}`}>{bot.service === "discord" ? <InDiscord bot={bot} /> : <InSlack bot={bot} />}</Section>
      <Section title="Connect it" about={`The server connects to ${bot.serviceName} by itself, so it doesn't have to be reachable from the internet.`}>
        <Secrets bot={bot} />
      </Section>
    </>
  )
}

const NEW_APP = "https://api.slack.com/apps?new_app=1"

function InSlack({ bot }: { bot: Bot }) {
  return (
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
          Under "Install App", install it. Someone who manages your workspace may have to approve that. Then copy the
          "Bot User OAuth Token". It begins with <Code>xoxb-</Code>.
        </MantineList.Item>
      </MantineList>
      <ToCopy label="App manifest" value={JSON.stringify(bot.setup, null, 2)} />
      <Text size="sm" c="dimmed">
        Each bot needs an app of its own. A free workspace can have 10 apps.
      </Text>
    </Stack>
  )
}

function InDiscord({ bot }: { bot: Bot }) {
  const { portal, name } = bot.setup as { portal: string; name: string }
  return (
    <Stack>
      <MantineList type="ordered" size="sm" spacing="xs">
        <MantineList.Item>
          Open{" "}
          <Anchor href={portal} target="_blank" rel="noreferrer" inherit>
            Discord's Developer Portal
          </Anchor>
          , press "New Application" and call it <b>{name}</b>.
        </MantineList.Item>
        <MantineList.Item>
          Under "Installation", choose "None" as "Install Link", and save. Otherwise, Discord doesn't let you do the next step.
        </MantineList.Item>
        <MantineList.Item>
          Under "Bot", turn off "Public Bot", so that nobody else can add it to their server. Turn on "Message Content
          Intent", so that it can read what people write to it. Then save.
        </MantineList.Item>
        <MantineList.Item>There, press "Reset Token" and copy the token. Discord shows it only once.</MantineList.Item>
        <MantineList.Item>
          Enter it below and press "Connect". The page then has a button to add the bot to your server in Discord. You have to
          be allowed to manage that server. After that, press "Connect" again.
        </MantineList.Item>
      </MantineList>
      <Text size="sm" c="dimmed">
        Each bot needs an app of its own, and works in one server.
      </Text>
      <Text size="sm" c="dimmed">
        Discord sends the swarm's server every message in all channels that the bot can see. The server only keeps those that are for the
        bot. To leave a channel out, turn off "View Channel" there for the bot's role in Discord.
      </Text>
    </Stack>
  )
}

function Secrets({ bot }: { bot: Bot }) {
  const [secrets, setSecrets] = useState<Record<string, string>>({})
  const save = useChange(() => request("PUT", `/bots/${bot.id}/secrets`, { secrets }), { quiet: true, done: () => modals.closeAll() })
  return (
    <Form save={() => save.mutate()} saving={save.isPending} error={save.error} button={bot.hasSecrets ? "Save" : "Connect"}>
      {bot.secretFields.map(({ name, label, begins }) => (
        <PasswordInput
          key={name}
          label={label}
          description={bot.hasSecrets ? "Leave it empty to keep the saved one" : undefined}
          placeholder={begins && `${begins}…`}
          value={secrets[name] ?? ""}
          onChange={(event) => {
            const { value } = event.currentTarget
            setSecrets((before) => ({ ...before, [name]: value }))
          }}
          required={!bot.hasSecrets}
          withAsterisk={false}
          // Not a password of this site, so browsers shouldn't offer or save one.
          autoComplete="new-password"
          data-1p-ignore
          data-lpignore="true"
        />
      ))}
    </Form>
  )
}

function Now({ bot }: { bot: Bot }) {
  const { connected, homeName, serviceName, dailyTokens } = bot
  const tokens = bot.secretFields.length > 1 ? "tokens" : "token"
  return (
    <Section title={homeName || serviceName}>
      <Setting title={`Connection to ${serviceName}`} about="It connects again by itself if it was interrupted.">
        <Group gap="xs">
          <Badge variant="light" color={connected ? "green" : "gray"}>
            {connected ? "Connected" : "Not connected"}
          </Badge>
          <Button size="xs" variant="default" onClick={() => openForm(`Change its ${tokens}`, <Secrets bot={bot} />)}>
            Change {tokens}
          </Button>
        </Group>
      </Setting>
      <Setting title="Used today" about="Tokens of all its agents.">
        <Text size="sm">
          {amount(bot.tokens)}
          {dailyTokens !== null && ` of ${amount(dailyTokens)}`}
        </Text>
      </Setting>
    </Section>
  )
}

/** Which account in the service is the owner's. */
export function Account({ bot, done }: { bot: Bot; done?: () => void }) {
  const path = `/bots/${bot.id}`
  const [code, setCode] = useState<BotCode>()
  const make = useChange(() => request<BotCode>("POST", `${path}/code`, {}), { done: setCode })
  const forget = useChange(() => request("DELETE", `${path}/code`), { done: () => setCode(undefined) })
  const confirmIt = useChange((account: string) => request("PUT", `${path}/account`, { account }), {
    quiet: true,
    done: () => {
      setCode(undefined)
      done?.()
    },
  })
  const { claim, serviceName, name } = bot
  if (claim)
    return (
      <Section title="Is this you?">
        <Stack align="flex-start">
          <Text size="sm">
            <b>{claim.name}</b> ({claim.account}) sent the code in {serviceName}. Whoever you confirm can always give this
            bot work and decide what its agents may do.
          </Text>
          {confirmIt.error && (
            <Alert color="red" role="alert">
              {confirmIt.error.message}
            </Alert>
          )}
          <Group>
            <Button loading={confirmIt.isPending} onClick={() => confirmIt.mutate(claim.account)}>
              Yes, that's me
            </Button>
            <Button variant="default" loading={forget.isPending} onClick={() => forget.mutate()}>
              No, that's someone else
            </Button>
          </Group>
        </Stack>
      </Section>
    )
  return (
    <Section title="Your account" about={`So that the bot knows you in ${serviceName}. Until then, it works for nobody.`}>
      {code ? (
        <Stack>
          <Text size="sm">
            Write this to {name} in a direct message in {serviceName}, not in a channel. It works once, until{" "}
            <When at={code.expiresAt} />.
            {bot.service === "discord" && ` In your server there, press ${name} in the list of members to write to it.`}
          </Text>
          <ToCopy label="Code" value={code.code} />
          <Text size="sm" role="status" c="dimmed">
            This page goes on by itself once the bot got it.
          </Text>
          <div>
            <Button size="xs" variant="default" loading={make.isPending} onClick={() => make.mutate()}>
              Make a new code
            </Button>
          </div>
        </Stack>
      ) : (
        <Button loading={make.isPending} onClick={() => make.mutate()}>
          Make a code
        </Button>
      )}
    </Section>
  )
}

function Machine({ bot }: { bot: Bot }) {
  const choose = useBotChange(bot, (machineId: string) => ({ machineId }))
  const unfit = bot.machines.filter(({ problem }) => problem)
  return (
    <Section title="Machine" about="Where its sandboxes run. They count toward your own limits there. A bot that works also needs about 1 GB on the host for its agents.">
      <Stack>
        {bot.machines.length === 0 ? (
          <Empty>You don't have access to any machines yet.</Empty>
        ) : (
          <Select
            aria-label="Machine"
            placeholder="Choose one"
            maw={400}
            data={bot.machines.map(({ id, name, problem }) => ({ value: id, label: name, disabled: problem !== null }))}
            value={choose.isPending ? choose.variables : bot.machineId}
            onChange={(id) => id && choose.mutate(id)}
            disabled={choose.isPending}
            allowDeselect={false}
          />
        )}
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

const LONGEST_INSTRUCTIONS = 10_000

function Instructions({ bot }: { bot: Bot }) {
  const [text, setText] = useState(bot.instructions)
  const save = useBotChange(bot, () => ({ instructions: text }), true)
  return (
    <Section title="Instructions" about="What its agents read before each conversation, such as what they are for and how they should answer.">
      <Form save={() => save.mutate(undefined)} saving={save.isPending} error={save.error} button="Save instructions" disabled={text === bot.instructions}>
        <Textarea
          aria-label="Instructions"
          placeholder="You help the greenhouse team with their web shop. Answer briefly."
          value={text}
          onChange={(event) => setText(event.currentTarget.value)}
          maxLength={LONGEST_INSTRUCTIONS}
          autosize
          minRows={3}
          maxRows={16}
        />
      </Form>
    </Section>
  )
}

function Commands({ bot }: { bot: Bot }) {
  const [commands, setCommands] = useState(bot.commands)
  const [list, setList] = useState(bot.allowedCommands.join("\n"))
  // Nobody sees the list otherwise, so it can't be wrong then.
  const allowedCommands = commands === "listed" ? list.split("\n") : bot.allowedCommands
  const save = useBotChange(bot, () => ({ commands, allowedCommands }), true)
  const isSame = commands === bot.commands && list === bot.allowedCommands.join("\n")
  return (
    <Section
      title="Commands"
      about="Whether its agents ask in the thread before they run something. They only reach their own sandbox, and from there what the machine's proxy allows. An administrator can have agents always ask on a machine, and that counts here too."
    >
      <Form save={() => save.mutate(undefined)} saving={save.isPending} error={save.error} button="Save commands" disabled={isSame}>
        <Radio.Group aria-label="Commands" value={commands} onChange={(value) => setCommands(value as Bot["commands"])}>
          <Stack gap="xs">
            <Radio
              value="never"
              label="Never ask"
              description="Agents run any command in their sandbox by themselves. They can change or delete all files there, and use the repositories that you give the bot."
            />
            <Radio value="listed" label="Ask outside a list" description="Commands on your list run at once. The thread is asked about others." />
            <Radio value="always" label="Always ask" description="The thread is asked about each command." />
          </Stack>
        </Radio.Group>
        {commands === "listed" && (
          <Textarea
            label="Commands that need nobody"
            description="One on each line, such as npm test. It also covers what comes after it, such as npm test -- --watch. The list saves clicks, but doesn't protect: npm test runs whatever the files say."
            value={list}
            onChange={(event) => setList(event.currentTarget.value)}
            styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
            autosize
            minRows={3}
            maxRows={12}
          />
        )}
      </Form>
    </Section>
  )
}

/** The server takes no more than this. */
const LARGEST = 1e12

export function TokensField(props: { label: string; description?: string; value: number | null; change: (value: number | null) => void }) {
  const { value, change, ...rest } = props
  return (
    <NumberInput
      {...rest}
      placeholder="No limit"
      min={1}
      max={LARGEST}
      allowDecimal={false}
      thousandSeparator=","
      hideControls
      value={value ?? ""}
      onChange={(entered) => change(entered === "" ? null : Number(entered))}
    />
  )
}

function Limit({ bot }: { bot: Bot }) {
  const [dailyTokens, setDailyTokens] = useState(bot.dailyTokens)
  const save = useBotChange(bot, () => ({ dailyTokens }), true)
  return (
    <Section title="Daily limit" about="How many tokens it can use in a day, everywhere together. Its threads hear when 75% and 90% are used. After that, it stops until the next day.">
      <Form save={() => save.mutate(undefined)} saving={save.isPending} error={save.error} button="Save limit" disabled={dailyTokens === bot.dailyTokens}>
        {bot.dailyTokens === null && bot.guests.length > 0 && (
          <Alert color="yellow" title="There is no limit yet">
            Everyone who may talk to it can give it as much work as they like, and you pay for it.
          </Alert>
        )}
        <TokensField label="Tokens in a day" value={dailyTokens} change={setDailyTokens} />
      </Form>
    </Section>
  )
}

function Remove({ bot }: { bot: Bot }) {
  const navigate = useNavigate()
  const remove = useChange(() => request("DELETE", `/bots/${bot.id}`), { done: () => navigate("/bots") })
  return (
    <Section title="Delete">
      <Setting title="Delete this bot" about="Ends its work, and deletes its sandboxes with all files, its AI connections and its tokens here.">
        <Button
          size="xs"
          color="red"
          variant="light"
          loading={remove.isPending}
          onClick={() =>
            confirm({
              title: `Delete ${bot.name}?`,
              text: `Its agents stop, and all of their files are deleted. What they wrote in ${bot.serviceName} stays there. The app stays there too, until you delete it.`,
              action: "Delete",
              run: remove.mutate,
            })
          }
        >
          Delete
        </Button>
      </Setting>
    </Section>
  )
}
