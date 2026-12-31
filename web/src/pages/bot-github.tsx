import { Alert, Anchor, Badge, Button, Checkbox, Group, List as Points, Loader, Radio, ScrollArea, Stack, Switch, Text, TextInput } from "@mantine/core"
import { useState } from "react"
import { Link, useNavigate, useParams, useSearchParams } from "react-router"

import { type Bot, type BotRepository, type Status, request, useApi, useChange } from "../api"
import { confirm, Empty, Facts, openForm, Section, ToCopy } from "../parts"
import { Form } from "./bots"
import { Card } from "./sign-in"

/** GitHub only takes a new app from a form that the browser sends. */
function send(address: string, manifest: string) {
  const form = document.createElement("form")
  form.method = "post"
  form.action = address
  const field = document.createElement("input")
  field.type = "hidden"
  field.name = "manifest"
  field.value = manifest
  form.append(field)
  document.body.append(form)
  form.submit()
}

/** Why someone who comes back from GitHub isn't done. The address only has the name. */
const PROBLEMS: Record<string, string> = {
  expired: "You came back too late, a second time, or in another browser than the one where you began. Try again on the page of your bot.",
  refused: "GitHub didn't accept that, or you didn't allow it there. Try again on the page of your bot.",
  unclear: "GitHub or this server had a problem. Try again on the page of your bot.",
  connected: "This bot has an app at GitHub already.",
}

const Outside = ({ to, children }: { to: string; children: string }) => (
  <Anchor href={to} target="_blank" rel="noreferrer" inherit>
    {children}
  </Anchor>
)

/** Says once what went wrong at GitHub. */
export function CameBack({ to }: { to: string }) {
  const [asked] = useSearchParams()
  const navigate = useNavigate()
  const problem = PROBLEMS[asked.get("problem") ?? ""]
  if (!problem) return null
  return (
    <Alert color="yellow" role="alert" title="That didn't work" withCloseButton closeButtonLabel="Close" onClose={() => navigate(to, { replace: true })}>
      {problem} If a new app is left over at GitHub, delete it there.
    </Alert>
  )
}

export function GitHub({ bot }: { bot: Bot }) {
  const { github } = bot
  if (!github) return <Connect bot={bot} />
  const { name, owner, isOrganization, hasKey, person } = github
  return (
    <Section title="GitHub" about="Its agents work on code with an app that belongs to this bot only." action={<Disconnect bot={bot} github={github} />}>
      <Stack>
        {!hasKey && (
          <Alert color="yellow" title="The key of its app is lost">
            Disconnect GitHub, delete the app there, and connect it again.
          </Alert>
        )}
        <Facts
          facts={[
            ["App", <Outside to={github.chooseAt}>{name}</Outside>],
            ["Belongs to", isOrganization ? `${owner} (organization)` : owner],
            ["You are", person ?? "Not known yet"],
          ]}
        />
        {hasKey && (person === null ? <ShowWho bot={bot} /> : <Repositories key={bot.repositories.map(({ id }) => id).join()} bot={bot} github={github} />)}
        {person !== null && <May bot={bot} />}
      </Stack>
    </Section>
  )
}

type Whose = "me" | "mine" | "theirs"

function Connect({ bot }: { bot: Bot }) {
  const [whose, setWhose] = useState<Whose>("me")
  const [organization, setOrganization] = useState("")
  const [link, setLink] = useState<string>()
  const path = `/bots/${bot.id}/github`
  const create = useChange(
    () => request<{ address: string; manifest: string }>("POST", path, whose === "me" ? {} : { organization }),
    { quiet: true, done: ({ address, manifest }) => send(address, manifest) },
  )
  const ask = useChange(() => request<{ address: string }>("POST", `${path}/link`, { organization }), {
    quiet: true,
    done: ({ address }) => setLink(address),
  })
  const next = whose === "theirs" ? ask : create
  const change = (value: Whose) => {
    setWhose(value)
    setLink(undefined)
    create.reset()
    ask.reset()
  }
  return (
    <Section title="GitHub" about="Lets its agents work on your code and open pull requests. It needs an app of its own there, and never does more than you may do yourself.">
      <Form
        save={() => next.mutate()}
        saving={next.isPending || create.isSuccess}
        error={next.error}
        button={whose !== "theirs" ? "Connect GitHub" : link ? "Make a new link" : "Make a link"}
      >
        <Radio.Group label="Where are the repositories?" value={whose} onChange={(value) => change(value as Whose)}>
          <Stack gap="xs" mt={6}>
            <Radio value="me" label="In my own account" />
            <Radio value="mine" label="In an organization that I own" />
            <Radio
              value="theirs"
              label="In an organization that someone else owns"
              description="Its owner creates the app with a link that you send them. They need no account here."
            />
          </Stack>
        </Radio.Group>
        {whose !== "me" && (
          <TextInput
            label="Organization"
            description="As in its address at GitHub"
            placeholder="greenhouse-team"
            value={organization}
            onChange={(event) => {
              setOrganization(event.currentTarget.value)
              setLink(undefined)
            }}
            required
            withAsterisk={false}
            autoComplete="off"
          />
        )}
        {link && whose === "theirs" ? (
          <>
            <ToCopy label="Link for its owner" value={link} />
            <Text size="sm" role="status">
              It works once, for one hour. They create the app with it, and choose repositories. This page goes on by itself after that.
            </Text>
          </>
        ) : (
          whose !== "theirs" && (
            <>
              <Text size="sm">GitHub asks you for three things, one after another:</Text>
              <Points type="ordered" size="sm" spacing={4}>
                <Points.Item>Create the app. Only this server gets its key.</Points.Item>
                <Points.Item>Show who you are there. The bot keeps your name, but no login of yours.</Points.Item>
                <Points.Item>Choose the repositories that the app may use.</Points.Item>
              </Points>
            </>
          )
        )}
      </Form>
    </Section>
  )
}

function ShowWho({ bot }: { bot: Bot }) {
  const go = useChange(() => request<{ address: string }>("POST", `/bots/${bot.id}/github/confirm`), {
    done: ({ address }) => location.assign(address),
  })
  return (
    <Alert color="yellow" title="Show who you are at GitHub">
      <Stack gap="sm" align="flex-start">
        <Text size="sm">
          Before each change, the bot asks GitHub whether you may do that yourself. So it has to know who you are there. It
          keeps your name, but no login of yours. If the app belongs to an organization, you have to be a member.
        </Text>
        <Button size="xs" loading={go.isPending || go.isSuccess} onClick={() => go.mutate()}>
          Continue at GitHub
        </Button>
      </Stack>
    </Alert>
  )
}

type App = NonNullable<Bot["github"]>

function Disconnect({ bot, github }: { bot: Bot; github: App }) {
  const disconnect = useChange(() => request("DELETE", `/bots/${bot.id}/github`), {
    done: () =>
      openForm(
        "GitHub is disconnected",
        <Text size="sm" role="alert">
          The app is still at GitHub. {github.isOrganization ? "An owner of the organization" : "You"} can{" "}
          <Outside to={github.deleteAt}>delete it there</Outside>.
        </Text>,
      ),
  })
  return (
    <Button
      size="xs"
      color="red"
      variant="light"
      loading={disconnect.isPending}
      onClick={() =>
        confirm({
          title: "Disconnect GitHub?",
          text: "The bot forgets its app and all repositories. What it opened in its sandboxes stays there, but it can't push or open pull requests any more.",
          action: "Disconnect",
          run: disconnect.mutate,
        })
      }
    >
      Disconnect
    </Button>
  )
}

/** Many repositories to choose from, with what is chosen first. */
function Choose(props: { all: BotRepository[]; chosen: number[]; change: (chosen: number[]) => void; label: string }) {
  const [search, setSearch] = useState("")
  const [first] = useState(props.chosen)
  const { all, chosen, change, label } = props
  const rank = ({ id }: BotRepository) => (first.includes(id) ? 0 : 1)
  const shown = all
    .filter(({ name }) => name.toLowerCase().includes(search.trim().toLowerCase()))
    .toSorted((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name))
  return (
    <Stack gap="xs">
      {all.length > 8 && (
        <TextInput aria-label="Search repositories" placeholder="Search" value={search} onChange={(event) => setSearch(event.currentTarget.value)} />
      )}
      <ScrollArea.Autosize mah={280}>
        <Stack gap={8} role="group" aria-label={label}>
          {shown.map(({ id, name, private: hidden }) => (
            <Checkbox
              key={id}
              checked={chosen.includes(id)}
              onChange={(event) => change(event.currentTarget.checked ? [...chosen, id] : chosen.filter((one) => one !== id))}
              label={
                <Group gap="xs">
                  <span style={{ overflowWrap: "anywhere" }}>{name}</span>
                  {!hidden && (
                    <Badge size="sm" variant="light" color="yellow">
                      Public
                    </Badge>
                  )}
                </Group>
              }
            />
          ))}
          {shown.length === 0 && <Empty>None has this name.</Empty>}
        </Stack>
      </ScrollArea.Autosize>
    </Stack>
  )
}

const isMixed = (chosen: BotRepository[]) => chosen.some((one) => one.private) && chosen.some((one) => !one.private)

const Mixed = () => (
  <Alert color="yellow" title="Private and public together">
    Something from a private repository could end up in a public pull request.
  </Alert>
)

function Repositories({ bot, github }: { bot: Bot; github: App }) {
  const before = bot.repositories.map(({ id }) => id)
  const [chosen, setChosen] = useState(before)
  // Each time, the server asks GitHub about all of them.
  const reach = useApi<{ repositories: BotRepository[]; more: number }>(`/bots/${bot.id}/github/repositories`, 600)
  const save = useChange(() => request("PUT", `/bots/${bot.id}/repositories`, { repositories: chosen }), { quiet: true })
  const { data, error } = reach
  const lost = data ? bot.repositories.filter(({ id }) => !data.repositories.some((one) => one.id === id)) : []
  const isSame = chosen.length === before.length && chosen.every((id) => before.includes(id))
  const all = [...(data?.repositories ?? []), ...lost]
  return (
    <Stack gap="sm">
      <Group justify="space-between">
        <Text fw={500} size="sm">
          Repositories that it may use
        </Text>
        <Button size="xs" variant="default" component="a" href={github.chooseAt} target="_blank" rel="noreferrer">
          Change its access at GitHub
        </Button>
      </Group>
      {error ? (
        <Alert color="yellow" role="alert">
          {error.message}
        </Alert>
      ) : !data ? (
        <Loader size="sm" aria-label="Asking GitHub" />
      ) : all.length === 0 ? (
        <Empty>The app reaches none that you can read. Change its access at GitHub, then come back to this page.</Empty>
      ) : (
        <Form save={() => save.mutate()} saving={save.isPending} error={save.error} button="Save repositories" disabled={isSame}>
          <Text size="sm" c="dimmed">
            Whoever may talk to the bot can read all of these through it, also without access at GitHub.
          </Text>
          <Choose all={all} chosen={chosen} change={setChosen} label="Repositories that it may use" />
          {lost.length > 0 && (
            <Text size="sm" c="dimmed">
              The app doesn't reach these any more, or you can't read them: {lost.map(({ name }) => name).join(", ")}. The bot
              can't use them.
            </Text>
          )}
          {data.more > 0 && (
            <Text size="sm" c="dimmed">
              The app reaches {data.more} more, which don't fit here. Give it fewer at GitHub.
            </Text>
          )}
          {isMixed(all.filter(({ id }) => chosen.includes(id))) && <Mixed />}
        </Form>
      )}
    </Stack>
  )
}

function May({ bot }: { bot: Bot }) {
  const change = useChange((code: string) => request("PATCH", `/bots/${bot.id}`, { code }))
  return (
    <Radio.Group
      label="What its agents may do there"
      description="Never more than you may do yourself. The bot asks GitHub again before each push, pull request and merge."
      value={change.isPending ? change.variables : bot.code}
      onChange={(code) => change.mutate(code)}
    >
      <Stack gap="xs" mt="xs">
        <Radio value="read" label="Only read" disabled={change.isPending} />
        <Radio
          value="pull_requests"
          label="Open pull requests"
          description="Each thread can push one branch of its own in each repository, and open a pull request from it."
          disabled={change.isPending}
        />
        <Radio
          value="merge"
          label="Merge too"
          description="Agents can ask the thread to merge their own pull request. Only you can press Merge, and people that you let."
          disabled={change.isPending}
        />
      </Stack>
    </Radio.Group>
  )
}

/** Which of the bot's repositories a channel has. */
export function OfChannel(props: { bot: Bot; own: boolean; chosen: number[]; change: (own: boolean, chosen: number[]) => void }) {
  const { bot, own, chosen, change } = props
  const has = own ? bot.repositories.filter(({ id }) => chosen.includes(id)) : bot.repositories
  return (
    <>
      <Switch
        label="Only some repositories"
        description="Otherwise, everyone in the channel can read all repositories of the bot through it."
        checked={own}
        onChange={(event) => change(event.currentTarget.checked, chosen)}
      />
      {own && <Choose all={bot.repositories} chosen={chosen} change={(chosen) => change(own, chosen)} label="Repositories of this channel" />}
      {isMixed(has) && <Mixed />}
    </>
  )
}

/** Where the owner of an organization creates the app of someone's bot. They may have no account here, so this
 * says nothing about the swarm or who asks. */
export function BotApp({ status }: { status: Status | undefined }) {
  const link = useParams().link ?? ""
  const [asked] = useSearchParams()
  if (link === "done")
    return (
      <Card title="Done" about="GitHub has saved that. You can close this page.">
        {status?.user && (
          <Button component={Link} to="/bots" mt="md">
            Your bots
          </Button>
        )}
      </Card>
    )
  if (link === "failed")
    return (
      <Card title="That didn't work">
        <Text size="sm" mt="md" role="alert">
          {asked.get("problem") === "elsewhere"
            ? "The app belongs to another account than the link was for, so the bot can't use it. Delete it at GitHub, and open the link again."
            : asked.get("problem") === "expired"
              ? "The link is too old or was used already. Ask for a new one, and delete the app at GitHub if there is one."
              : "GitHub or this server had a problem. Open the link again, or ask for a new one. If a new app is left over at GitHub, delete it there."}
        </Text>
      </Card>
    )
  return <Asked link={link} />
}

function Asked({ link }: { link: string }) {
  const path = `/bot-app/${encodeURIComponent(link)}`
  // Once is enough, and each wrong one counts.
  const asked = useApi<{ bot: string; organization: string }>(path, 3600)
  const create = useChange(() => request<{ address: string; manifest: string }>("POST", path), {
    quiet: true,
    done: ({ address, manifest }) => send(address, manifest),
  })
  const { data, error } = asked
  if (!data)
    return error ? (
      <Card title="This link doesn't work">
        <Text size="sm" mt="md" role="alert">
          {error.message}
        </Text>
      </Card>
    ) : (
      <Card title="One moment">
        <Loader size="sm" mt="md" aria-label="Loading" />
      </Card>
    )
  return (
    <Card title={`An app for ${data.bot}`} about={`Someone asks you to create an app for their bot in ${data.organization} at GitHub.`}>
      <Stack mt="md">
        <Points size="sm" spacing="xs">
          <Points.Item>You choose which repositories it may use, and can change or end that at GitHub at any time.</Points.Item>
          <Points.Item>There, it can read and change code, and open and merge pull requests. The bot never does more than the person whose it is may do themselves.</Points.Item>
          <Points.Item>Only an owner of {data.organization} can create it. If you don't know who sent you this link, close this page.</Points.Item>
        </Points>
        {create.error && (
          <Alert color="red" role="alert">
            {create.error.message}
          </Alert>
        )}
        <Button loading={create.isPending || create.isSuccess} onClick={() => create.mutate()}>
          Continue at GitHub
        </Button>
      </Stack>
    </Card>
  )
}
