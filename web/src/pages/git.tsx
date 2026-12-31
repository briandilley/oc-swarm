import {
  Alert,
  Anchor,
  Badge,
  Button,
  Checkbox,
  Code,
  CopyButton,
  Group,
  List as Points,
  Loader,
  ScrollArea,
  Stack,
  Switch,
  Text,
  TextInput,
} from "@mantine/core"
import { modals } from "@mantine/modals"
import { notifications } from "@mantine/notifications"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useLocation, useSearchParams } from "react-router"

import { client, type Ended, type GitConnecting, type GitConnection, type GitReach, request, useApi, useChange } from "../api"
import { confirm, Empty, Facts, Loaded, openForm, Page, Section, Setting, When } from "../parts"

const NEW = "/git-connections/new"
const APPS = "https://github.com/settings/apps"

const STILL_WORKS =
  "GitHub isn't answering, so a copy of the login could still work, for 8 hours at most. The server keeps trying to end it."

/** Those that sandboxes can have. */
export const usable = (all: GitConnection[] | undefined) => all?.filter(({ account, confirmed }) => account && confirmed) ?? []

/** Tells it apart from the others, if there are any. */
export const nameOf = ({ name, account }: GitConnection, all: GitConnection[]) => (all.length > 1 && account ? `${name} as ${account}` : name)

/** What any code in a sandbox can do with it. */
export const whatItReaches = ({ kind, account }: GitConnection) =>
  kind === "gh" ? `every repository that ${account} reaches` : "the repositories that you chose"

export function GitConnections() {
  const connections = useApi<GitConnection[]>("/git-connections", 10)
  const connecting = useApi<GitConnecting | null>(NEW, 2)
  const [asked] = useSearchParams()
  // What they had filled in there.
  const { state } = useLocation()
  const now = connecting.data
  // The new account is in the list then, and has replaced an older connection to the same one.
  useEffect(() => {
    if (now?.state === "connected") void client.invalidateQueries({ queryKey: ["/git-connections"] })
  }, [now?.state])
  const [hadApp, setHadApp] = useState(false)
  const app = connections.data?.some(({ deleteAt }) => deleteAt)
  useEffect(() => {
    if (app) setHadApp(true)
  }, [app])
  return (
    <Page
      title="Git connections"
      action={
        (asked.get("from") === "set-up" || asked.get("from") === "session") && (
          <Button
            size="xs"
            variant={usable(connections.data).length > 0 ? "filled" : "default"}
            component={Link}
            {...(asked.get("from") === "session" ? { to: "/sessions/new", state } : { to: "/set-up" })}
          >
            {asked.get("from") === "session" ? "Back to your new session" : "Back to Set up your machines"}
          </Button>
        )
      }
      about="With one, git and gh in your sandboxes can use your GitHub account. Only you can see or use it, and administrators can't tell that you have any."
    >
      {hadApp && app === false && now?.state === "connected" && (
        <Alert color="blue" role="status" title="You don't need the old app any more">
          <Outside to={APPS}>Delete OpenCode Swarm at GitHub</Outside>. The new connection works without it.
        </Alert>
      )}
      <Loaded query={connections}>
        {(all) => (
          <Loaded query={connecting}>
            {(now) => {
              const busy = now?.state === "waiting" || now?.state === "failed"
              const connect = <Connect key="connect" now={now} others={all.length} />
              return [
                (busy || all.length === 0) && connect,
                ...all.map((connection) =>
                  connection.account && !connection.confirmed ? (
                    <IsItYours key={connection.id} connection={connection} />
                  ) : (
                    <Connection key={connection.id} connection={connection} several={all.length > 1} />
                  ),
                ),
                !busy && all.length > 0 && connect,
              ]
            }}
          </Loaded>
        )}
      </Loaded>
    </Page>
  )
}

const Outside = ({ to, children }: { to: string; children: string }) => (
  <Anchor href={to} target="_blank" rel="noreferrer" inherit>
    {children}
  </Anchor>
)

const useConnect = () => useChange(() => request<GitConnecting>("POST", NEW, {}), { done: () => window.scrollTo({ top: 0 }) })

function Connect({ now, others }: { now: GitConnecting | null; others: number }) {
  const connect = useConnect()
  if (now?.state === "waiting") return <EnterCode {...now} />
  const failed = now?.state === "failed"
  return (
    <Section title={others > 0 ? "Another account" : "Connect GitHub"}>
      <Stack>
        {failed && (
          <Alert color="yellow" role="alert" title="GitHub isn't connected">
            {now.reason}
          </Alert>
        )}
        {others > 0 && !failed ? (
          <Text size="sm">
            If you have more than one account at GitHub, such as one for work, connect each of them. The swarm then takes the one that
            fits a repository.
          </Text>
        ) : (
          <>
            <Text size="sm">
              You enter a short code at GitHub. GitHub then calls the login <b>GitHub CLI</b>, because its own tool gets it for the swarm.
              With this login, the sandboxes that you choose can:
            </Text>
            <Points size="sm" spacing={4}>
              <Points.Item>
                read and change <b>every repository of your account</b>, also later ones and those of your organizations
              </Points.Item>
              <Points.Item>open, approve and merge pull requests, also in other people's projects</Points.Item>
              <Points.Item>change GitHub Actions workflows, and write gists</Points.Item>
            </Points>
            <Text size="sm">
              GitHub can't limit this login to some repositories. An agent that <b>works without asking</b> can do all of this without asking
              you. You can end the login on this page at any time.
            </Text>
          </>
        )}
        <Group>
          <Button variant={others > 0 && !failed ? "default" : "filled"} loading={connect.isPending} onClick={() => connect.mutate()}>
            {failed ? "Get a new code" : others > 0 ? "Connect another account" : "Connect GitHub"}
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

function EnterCode({ code, page, until }: { code: string; page: string; until: string }) {
  const cancel = useChange(() => request("DELETE", NEW))
  const time = new Date(until).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
  return (
    <Section title="Enter this code at GitHub">
      <Stack>
        <Group gap="md">
          <Code fz={28} fw={700} px="md" py="xs" aria-label="Code" style={{ letterSpacing: 2, whiteSpace: "nowrap" }}>
            {code}
          </Code>
          <CopyButton value={code}>
            {({ copied, copy }) => (
              <Button variant="default" onClick={copy}>
                {copied ? "Copied" : "Copy code"}
              </Button>
            )}
          </CopyButton>
          <Button component="a" href={page} target="_blank" rel="noreferrer">
            Open GitHub
          </Button>
        </Group>
        <Points type="ordered" size="sm" spacing={4}>
          <Points.Item>GitHub takes the account that your browser is signed in to there. Change it first if you want another one.</Points.Item>
          <Points.Item>Enter the code, and allow GitHub CLI.</Points.Item>
          <Points.Item>
            If GitHub lists organizations with <b>Authorize</b> beside them, press it for each that you work with. Without that, their
            repositories are missing.
          </Points.Item>
          <Points.Item>Come back here. This page goes on by itself.</Points.Item>
        </Points>
        <Text size="sm">
          <b>Only enter a code that you see here yourself.</b> If someone sends you one, they want to get into your account.
        </Text>
        <Group justify="space-between">
          <Group gap="xs" role="status">
            <Loader size="xs" />
            <Text size="sm">Waiting for you at GitHub. The code works until {time}.</Text>
          </Group>
          <Button size="xs" variant="default" loading={cancel.isPending} onClick={() => cancel.mutate()}>
            Cancel
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

/** Anyone who has the code can enter it, also with another account. */
function IsItYours({ connection }: { connection: GitConnection }) {
  const [personal, setPersonal] = useState(true)
  const path = `/git-connections/${connection.id}`
  const yes = useChange(() => request<Ended>("PATCH", path, { confirmed: true, personal }), { done: tellIfStillWorks })
  const no = useChange(() => request<Ended>("DELETE", path), { done: tellIfStillWorks })
  return (
    <Section title="Is this your account?">
      <Stack>
        <Text size="lg" fw={600} style={{ overflowWrap: "anywhere" }}>
          <Outside to={`https://github.com/${connection.account}`}>{connection.account ?? ""}</Outside>
        </Text>
        <Text size="sm">Someone entered the code with this account at GitHub. No sandbox can use it before you say that it is yours.</Text>
        <Checkbox
          label="All my personal sandboxes may use it, also later ones"
          description="Any code in there can then read and change every repository that this account reaches, and open, approve and merge pull requests."
          checked={personal}
          onChange={(event) => setPersonal(event.currentTarget.checked)}
        />
        <Group>
          <Button loading={yes.isPending} disabled={no.isPending} onClick={() => yes.mutate()}>
            Yes, use it
          </Button>
          <Button variant="default" loading={no.isPending} disabled={yes.isPending} onClick={() => no.mutate()}>
            No, disconnect it
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

function Connection({ connection, several }: { connection: GitConnection; several: boolean }) {
  const { account, kind, signedIn, usual, authorName, authorEmail } = connection
  const path = `/git-connections/${connection.id}`
  const connect = useConnect()
  const makeUsual = useChange(() => request<Ended>("PATCH", path, { usual: true }))
  const disconnect = useChange(() => request<Ended>("DELETE", path), {
    done: ({ ended }) =>
      modals.open({
        title: `${account ?? "GitHub"} is disconnected`,
        children: (
          <Text size="sm" role="alert">
            {ended ? "The login doesn't work any more." : STILL_WORKS}
            {connection.deleteAt && (
              <>
                {" "}
                The app that you created is still at GitHub. If you don't need it,{" "}
                <Outside to={connection.deleteAt}>delete it there</Outside>.
              </>
            )}
          </Text>
        ),
      }),
  })
  const askToDisconnect = () =>
    confirm({
      title: `Disconnect ${account ?? "GitHub"}?`,
      text: "This ends the login at GitHub, so git and gh in your sandboxes can't use it any more. Your sessions go on without it.",
      action: "Disconnect",
      run: () => disconnect.mutate(),
    })
  const again = (
    <Button size="xs" loading={connect.isPending} onClick={() => connect.mutate()}>
      Connect again
    </Button>
  )
  return (
    <>
      <Section
        title={account ?? connection.name}
        action={
          <Group gap="xs">
            {several && usual && <Badge variant="light">Usual account</Badge>}
            <Button
              size="xs"
              color="red"
              variant="light"
              loading={disconnect.isPending}
              onClick={askToDisconnect}
              aria-label={`Disconnect ${account ?? "GitHub"}`}
            >
              Disconnect
            </Button>
          </Group>
        }
      >
        <Stack>
          {!signedIn ? (
            <Alert color="yellow" title={account ? "The login has ended" : "You haven't finished"}>
              <Stack gap="sm" align="flex-start">
                {account
                  ? "Your sandboxes can't use this account right now. Connect it again with a new code. Everything that you chose here stays."
                  : "There is an app at GitHub, but it may not act for you yet. You don't need it any more. Connect again with a code, then disconnect this one."}
                {again}
              </Stack>
            </Alert>
          ) : (
            kind === "app" && (
              <Alert color="blue" title="Connect again to reach everything">
                <Stack gap="sm" align="flex-start">
                  This connection uses an app of your own at GitHub, and only reaches the repositories that you chose there. If you
                  connect the same account again with a code, it reaches all of them, and pull requests in other people's projects work
                  too. Everything that you chose here stays. This one also goes on working if you don't.
                  {again}
                </Stack>
              </Alert>
            )
          )}
          <Facts
            facts={[
              ["Connected", <When at={connection.createdAt} />],
              ...(account
                ? ([
                    [
                      "Your commits",
                      <Group gap="xs">
                        <Text size="sm" style={{ overflowWrap: "anywhere" }}>
                          {authorName} &lt;{authorEmail}&gt;
                        </Text>
                        <Button
                          size="compact-xs"
                          variant="default"
                          aria-label={several ? `Change the name in commits of ${account}` : undefined}
                          onClick={() => openForm("Name and email in your commits", <AuthorForm connection={connection} />)}
                        >
                          Change
                        </Button>
                      </Group>,
                    ],
                  ] satisfies [string, ReactNode][])
                : []),
            ]}
          />
          {several && account && !usual && (
            <Group gap="sm">
              <Button size="xs" variant="default" loading={makeUsual.isPending} onClick={() => makeUsual.mutate()}>
                Make {account} the usual account
              </Button>
              <Text size="sm" c="dimmed">
                That one counts if several fit a repository, or if there is none.
              </Text>
            </Group>
          )}
        </Stack>
      </Section>
      {signedIn && <Reach connection={connection} />}
      {account && <Sandboxes connection={connection} several={several} />}
    </>
  )
}

function Reach({ connection }: { connection: GitConnection }) {
  const reach = useApi<GitReach>(`/git-connections/${connection.id}/repositories`, 60)
  const { data, error } = reach
  const { kind, account, chooseAt } = connection
  return (
    <Section
      title={`What ${account} reaches`}
      about={kind === "app" ? "As GitHub says right now. You choose this there." : "As GitHub says right now, the latest changes first."}
      action={
        chooseAt && (
          <Button size="xs" variant="default" component="a" href={chooseAt} target="_blank" rel="noreferrer">
            Choose repositories
          </Button>
        )
      }
    >
      {error ? (
        <Alert color="yellow" role="alert" title="Unknown">
          {error.message}
        </Alert>
      ) : !data ? (
        <Loader size="sm" aria-label="Asking GitHub" />
      ) : data.accounts.length === 0 ? (
        <Empty>
          {kind === "app" ? "Nothing yet. Choose repositories at GitHub, then come back to this page." : "This account has no repositories yet."}
        </Empty>
      ) : (
        <Stack gap="sm">
          {kind === "app" ? (
            data.accounts.map(({ name, all, workflows }) => (
              <Text key={name} size="sm">
                {all ? `All repositories of ${name}, also later ones.` : `Only chosen repositories of ${name}.`}{" "}
                {workflows ? "It may change workflows." : "It can't change workflows."}
              </Text>
            ))
          ) : (
            <Text size="sm">
              Everything that this account does, also later: {data.repositories.length + data.more}{" "}
              {data.repositories.length + data.more === 1 ? "repository" : "repositories"} of {data.accounts.map(({ name }) => name).join(", ")}.
              If an organization is missing that has a sign-in of its own, open <Code>github.com/orgs/NAME/sso</Code> with its name, sign in
              there, and connect this account again.
            </Text>
          )}
          <ScrollArea.Autosize mah={280}>
            <Stack gap={6}>
              {data.repositories.map(({ name, address, private: hidden }) => (
                <Group key={name} gap="xs" wrap="nowrap" align="flex-start">
                  <Text size="sm" style={{ overflowWrap: "anywhere" }}>
                    <Outside to={address}>{name}</Outside>
                  </Text>
                  {hidden && (
                    <Badge size="sm" variant="light" color="gray" style={{ flexShrink: 0 }}>
                      Private
                    </Badge>
                  )}
                </Group>
              ))}
              {data.more > 0 && <Text size="sm">And {data.more} more.</Text>}
            </Stack>
          </ScrollArea.Autosize>
        </Stack>
      )}
    </Section>
  )
}

function Sandboxes({ connection, several }: { connection: GitConnection; several: boolean }) {
  const change = useChange(
    (personal: boolean) => request<Ended>("PATCH", `/git-connections/${connection.id}`, { personal }),
    { done: tellIfStillWorks },
  )
  const { account, kind } = connection
  const label = (name: string) => (several ? `${name}, as ${account}` : name)
  return (
    <Section
      title={`Sandboxes that may use ${account}`}
      about={`Any code in these can read and change ${whatItReaches(connection)}, and open, approve and merge pull requests there. Agents that work without asking do so without asking you. Turning one off counts at once, also while it runs.`}
    >
      <Setting title="All my personal sandboxes" about="Also later ones, unless you turn one off below.">
        <Switch
          aria-label={label("All my personal sandboxes")}
          checked={connection.personal}
          disabled={change.isPending}
          onChange={(event) => change.mutate(event.currentTarget.checked)}
        />
      </Setting>
      {connection.sandboxes.map((sandbox) => {
        const name = sandbox.personal ? `Your sandbox on ${sandbox.machineName}` : sandbox.title || sandbox.name
        return (
          <Setting key={sandbox.id} title={name} about={sandbox.personal ? "Personal" : `On ${sandbox.machineName}`}>
            <GitSwitch connection={connection.id} sandbox={sandbox.id} allowed={sandbox.allowed} label={label(name)} />
          </Setting>
        )
      })}
      <Text size="sm" c="dimmed" mt="sm">
        A session can also start from one of your private repositories in a sandbox that isn't on here.{" "}
        {kind === "gh"
          ? "The server then gets it, and that sandbox never has the login."
          : "That sandbox can only read this one, and only while it copies it."}
      </Text>
    </Section>
  )
}

const tellIfStillWorks = ({ ended }: Ended) => {
  if (!ended) notifications.show({ color: "yellow", title: "An earlier login may still work", message: STILL_WORKS, autoClose: 15_000 })
}

/** Lets one sandbox use a Git connection, or not any more. */
export function GitSwitch(props: { connection: string; sandbox: string; allowed: boolean; label: string }) {
  const path = `/git-connections/${props.connection}/sandboxes/${props.sandbox}`
  const change = useChange((allowed: boolean) => request<Ended>(allowed ? "PUT" : "DELETE", path), { done: tellIfStillWorks })
  return (
    <Switch
      aria-label={props.label}
      checked={props.allowed}
      disabled={change.isPending}
      onChange={(event) => change.mutate(event.currentTarget.checked)}
    />
  )
}

function AuthorForm({ connection }: { connection: GitConnection }) {
  const [name, setName] = useState(connection.authorName)
  const [email, setEmail] = useState(connection.authorEmail)
  const save = useChange(
    () => request("PATCH", `/git-connections/${connection.id}`, { author: { name, email } }),
    { quiet: true, done: () => modals.closeAll() },
  )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <TextInput
          label="Name"
          value={name}
          onChange={(event) => setName(event.currentTarget.value)}
          required
          maxLength={200}
          autoComplete="off"
          data-autofocus
        />
        <TextInput
          label="Email"
          description="Everyone who sees a commit sees this. GitHub's private address knows that it's you, and nobody can write to it."
          value={email}
          onChange={(event) => setEmail(event.currentTarget.value)}
          required
          maxLength={200}
          inputMode="email"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
        />
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Save
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
