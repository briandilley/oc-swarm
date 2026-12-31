import { Alert, Anchor, Button, Center, Checkbox, Group, Loader, Radio, ScrollArea, Stack, Text, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"
import { useNavigate, useSearchParams } from "react-router"

import { request, type SlackBot, type SlackReach, type SlackRepository, useApi, useChange } from "../api"
import { confirm, Empty, openForm, Section, Setting } from "../parts"

/** Why an administrator who comes back from GitHub hasn't connected it. The address only has the name. */
const PROBLEMS: Record<string, string> = {
  expired: "You came back too late, a second time, or in another browser than the one where you began. Try again below.",
  refused: "GitHub didn't accept that. Try again below.",
  unclear: "GitHub or this server had a problem. Try again below.",
  connected: "The bot is connected already.",
}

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

/** The bot's own app at GitHub, and what agents may do with it. */
export function Code({ bot }: { bot: SlackBot }) {
  const [asked] = useSearchParams()
  const navigate = useNavigate()
  const problem = PROBLEMS[asked.get("problem") ?? ""]
  return (
    <Section title="GitHub" about="Lets agents work with the repositories that you choose for each channel. Nobody's own Git connection is used.">
      <Stack>
        {problem && (
          <Alert
            color="yellow"
            role="alert"
            title="That didn't work"
            withCloseButton
            closeButtonLabel="Close"
            onClose={() => navigate("/slack-bot", { replace: true })}
          >
            {problem}
          </Alert>
        )}
        {bot.github ? <Connected github={bot.github} code={bot.code} /> : <Connect />}
      </Stack>
    </Section>
  )
}

function Connect() {
  const [owner, setOwner] = useState("organization")
  const [name, setName] = useState("")
  const organization = owner === "organization" ? name.trim() : ""
  const connect = useChange(() => request<{ address: string; manifest: string }>("POST", "/slack-bot/github", { organization }), {
    quiet: true,
    done: ({ address, manifest }) => send(address, manifest),
  })
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        connect.mutate()
      }}
    >
      <Stack maw={560}>
        <Text size="sm">GitHub asks you to create an app for the bot, and then which repositories it may use.</Text>
        <Radio.Group label="Where are the repositories?" value={owner} onChange={setOwner}>
          <Stack gap={6} mt={6}>
            <Radio value="organization" label="In an organization that you own" />
            <Radio value="own" label="In my own account at GitHub" />
          </Stack>
        </Radio.Group>
        {owner === "organization" && (
          <TextInput
            label="Organization"
            description="As in its address, such as github.com/greenhouse-team"
            placeholder="greenhouse-team"
            value={name}
            onChange={(event) => setName(event.currentTarget.value)}
            required
            withAsterisk={false}
          />
        )}
        {connect.error && (
          <Alert color="red" role="alert">
            {connect.error.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" size="xs" loading={connect.isPending || connect.isSuccess}>
            Connect GitHub
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

function Connected({ github, code }: { github: NonNullable<SlackBot["github"]> } & Pick<SlackBot, "code">) {
  const { name, owner, hasKey, chooseAt, deleteAt } = github
  const choose = useChange((code: SlackBot["code"]) => request("PUT", "/slack-bot/code", { code }))
  const disconnect = useChange(() => request("DELETE", "/slack-bot/github"), {
    done: () =>
      modals.open({
        title: "GitHub is disconnected",
        children: (
          <Text size="sm">
            Its key here is gone. Now{" "}
            <Anchor href={deleteAt} target="_blank" rel="noreferrer" inherit>
              delete the app at GitHub
            </Anchor>{" "}
            too.
          </Text>
        ),
      }),
  })
  return (
    <>
      {!hasKey && (
        <Alert color="red" title="The key of the app is missing">
          The server's encryption key was replaced, and this key was lost with it. Disconnect GitHub and connect it again.
        </Alert>
      )}
      <Setting title={owner} about={`Its app at GitHub is called ${name}.`}>
        <Group gap="xs">
          <Button size="xs" variant="default" component="a" href={chooseAt} target="_blank" rel="noreferrer">
            Change its access at GitHub
          </Button>
          <Button
            size="xs"
            color="red"
            variant="light"
            loading={disconnect.isPending}
            onClick={() =>
              confirm({
                title: "Disconnect GitHub?",
                text: "Agents can't open, fetch or push any more, and all channels lose their repositories here. Pull requests and branches at GitHub stay.",
                action: "Disconnect",
                run: disconnect.mutate,
              })
            }
          >
            Disconnect GitHub
          </Button>
        </Group>
      </Setting>
      <CodeField code={choose.isPending ? choose.variables : code} change={choose.mutate} disabled={choose.isPending} />
      <Text size="sm" c="dimmed">
        A pushed branch can start GitHub Actions, with what your workflows are allowed to do. Protect secrets there as from
        anyone who can push. And use a machine for the bot that doesn't allow github.com itself, because its git doesn't need that.
      </Text>
    </>
  )
}

/** What agents may do in repositories. */
export function CodeField(props: {
  code: SlackBot["code"]
  change: (code: SlackBot["code"]) => void
  disabled?: boolean
}) {
  const { code, change, disabled } = props
  return (
    <>
      <Radio.Group label="What agents may do" value={code} onChange={(code) => change(code as SlackBot["code"])}>
        <Stack gap="xs" mt={6}>
          <Radio
            value="merge"
            label="Merge too"
            description="They can also ask the thread to merge their own pull request. GitHub's rules for the branch count too."
            disabled={disabled}
          />
          <Radio
            value="pull_requests"
            label="Open pull requests"
            description="Each thread can push one branch of its own in each repository, and nothing else. It can't merge."
            disabled={disabled}
          />
          <Radio value="read" label="Only read" description="Agents can look at the code, and change only their copy." disabled={disabled} />
        </Stack>
      </Radio.Group>
      {code === "merge" && (
        <Alert color="yellow" title="One click can change your main branch">
          The thread is asked before each merge, and everyone who can allow commands and merges can say yes, also without access at GitHub.
          So that someone looks at the code first, protect the branch at GitHub: require a review, have it dismiss approvals after a new push, and don't let the bot's app bypass that.
          Passing checks alone don't stop a tricked agent, because it can change the tests.
        </Alert>
      )}
    </>
  )
}

/** Under a channel that is on. */
export function Repositories({ channel, chosen }: { channel: { id: string; name: string }; chosen: SlackRepository[] }) {
  const open = () =>
    openForm(`Repositories for #${channel.name}`, <Choose channel={channel.id} before={chosen} />)
  const [first, ...others] = chosen
  const shown = !first ? "No repositories" : others.length ? `${chosen.length} repositories` : first.name
  return (
    <Group gap="xs">
      <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
        {shown}
      </Text>
      <Button size="compact-xs" variant="default" onClick={open} aria-label={`Choose repositories for #${channel.name}`}>
        Choose repositories
      </Button>
    </Group>
  )
}

function Choose({ channel, before }: { channel: string; before: SlackRepository[] }) {
  const found = useApi<SlackReach>("/slack-bot/github/repositories")
  const [search, setSearch] = useState("")
  const [draft, setDraft] = useState(() => new Set(before.map(({ id }) => id)))
  // Without the list, for example while GitHub is away, they can still be taken away.
  const all = found.data?.repositories ?? (found.error ? before : undefined)
  // Those that the app doesn't reach any more go when this is saved.
  const chosen = all ? all.filter(({ id }) => draft.has(id)) : before
  const save = useChange(
    () => request("PUT", `/slack-bot/channels/${channel}/repositories`, { repositories: chosen.map(({ id }) => id) }),
    { quiet: true, done: () => modals.closeAll() },
  )
  const words = search.trim().toLowerCase()
  const more = found.data?.more ?? 0
  const shown = (all ?? []).filter(({ name }) => name.toLowerCase().includes(words))
  const change = (some: SlackRepository[], on: boolean) => {
    const next = new Set(draft)
    for (const { id } of some) {
      if (on) next.add(id)
      else next.delete(id)
    }
    setDraft(next)
  }
  const count = shown.filter(({ id }) => draft.has(id)).length
  const isMixed = chosen.some((one) => one.private) && chosen.some((one) => !one.private)
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        <Text size="sm">Everyone in the channel can have agents read these, also people who can't see them at GitHub.</Text>
        {found.error && (
          <Alert color="yellow" role="alert" title="The list isn't here right now">
            {found.error.message}
            {before.length > 0 && " You can still take repositories away."}
          </Alert>
        )}
        {!all ? (
          <Center py="xl">
            <Loader aria-label="Loading" />
          </Center>
        ) : all.length === 0 ? (
          !found.error && <Empty>The app reaches no repositories yet. Change its access at GitHub first.</Empty>
        ) : (
          <Stack gap="xs">
            <TextInput aria-label="Search" placeholder="Search" value={search} onChange={(event) => setSearch(event.currentTarget.value)} />
            <Checkbox
              label={words ? `Select all ${shown.length} found` : `Select all ${shown.length}`}
              checked={shown.length > 0 && count === shown.length}
              indeterminate={count > 0 && count < shown.length}
              disabled={shown.length === 0}
              onChange={(event) => change(shown, event.currentTarget.checked)}
            />
            <ScrollArea.Autosize mah={320} type="auto" offsetScrollbars>
              <Stack gap="xs" pl="md">
                {shown.map((one) => (
                  <Checkbox
                    key={one.id}
                    label={one.private ? one.name : `${one.name} (public)`}
                    checked={draft.has(one.id)}
                    onChange={(event) => change([one], event.currentTarget.checked)}
                    styles={{ label: { overflowWrap: "anywhere" } }}
                  />
                ))}
              </Stack>
            </ScrollArea.Autosize>
            <Text size="xs" c="dimmed">
              This selects those that are there now. Ones that you create later have to be added here.
              {more > 0 && ` There are ${more} more, which is too many to show. Give the app access to fewer at GitHub.`}
            </Text>
          </Stack>
        )}
        {isMixed && (
          <Alert color="yellow" title="Private and public together">
            Someone could trick an agent into copying private code into a public repository. Better use a channel for each.
          </Alert>
        )}
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending} disabled={!all || (!!found.error && before.length === 0)}>
            Save repositories
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
