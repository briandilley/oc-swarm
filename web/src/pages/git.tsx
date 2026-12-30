import {
  Alert,
  Anchor,
  Badge,
  Button,
  Checkbox,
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
import { Link, useNavigate, useSearchParams } from "react-router"

import { type Ended, type GitConnection, type GitReach, request, useApi, useChange } from "../api"
import { confirm, Empty, Facts, Loaded, openForm, Page, Section, Setting, When } from "../parts"

/** Why someone who comes back from GitHub isn't connected. The address only has the name. */
const PROBLEMS: Record<string, string> = {
  expired: "You came back too late, a second time, or in another browser than the one where you began. Try again below.",
  refused: "GitHub didn't accept that, or you didn't allow it there. Try again below.",
  unclear: "GitHub or this server had a problem. Try again below.",
  connected: "You have connected GitHub already.",
}

const STILL_WORKS =
  "GitHub isn't answering, so a copy of the login could still work, for 8 hours at most. The server keeps trying to end it."

/** Whether this tab came here to set up machines. GitHub always leads back to the same address,
 * so that can't say it. */
export const settingUp = {
  begin: () => sessionStorage.setItem("setting-up", "yes"),
  is: () => sessionStorage.getItem("setting-up") !== null,
  end: () => sessionStorage.removeItem("setting-up"),
}

export function GitConnections() {
  const connections = useApi<GitConnection[]>("/git-connections", 10)
  const [asked] = useSearchParams()
  const navigate = useNavigate()
  const problem = PROBLEMS[asked.get("problem") ?? ""]
  const cameHere = asked.get("from") === "set-up"
  useEffect(() => {
    if (cameHere) settingUp.begin()
  }, [cameHere])
  return (
    <Page
      title="Git connections"
      action={
        (cameHere || settingUp.is()) && (
          <Button size="xs" variant={connections.data?.some(({ signedIn }) => signedIn) ? "filled" : "default"} component={Link} to="/set-up">
            Back to Set up your machines
          </Button>
        )
      }
      about="With one, git and gh in your sandboxes can use your private repositories. Only you can see or use it, and administrators can't tell that you have any."
    >
      {problem && (
        <Alert
          color="yellow"
          role="alert"
          title="That didn't work"
          withCloseButton
          closeButtonLabel="Close"
          onClose={() => navigate("/git", { replace: true })}
        >
          {problem} If an app called OpenCode Swarm is left over, you can{" "}
          <Outside to="https://github.com/settings/apps">delete it at GitHub</Outside>.
        </Alert>
      )}
      <Loaded query={connections}>
        {(all) =>
          all.length === 0 ? <Connect /> : all.map((connection) => <Connection key={connection.id} connection={connection} />)
        }
      </Loaded>
    </Page>
  )
}

const Outside = ({ to, children }: { to: string; children: string }) => (
  <Anchor href={to} target="_blank" rel="noreferrer" inherit>
    {children}
  </Anchor>
)

const Limits = () => (
  <Text size="sm">
    Pull requests in other people's projects don't work with this. Run <b>gh auth login</b> in the sandbox for those.
  </Text>
)

function Connect() {
  const [personal, setPersonal] = useState(true)
  const [workflows, setWorkflows] = useState(false)
  const connect = useChange(
    () => request<{ address: string; manifest: string }>("POST", "/git-connections", { personal, workflows }),
    { done: ({ address, manifest }) => send(address, manifest) },
  )
  return (
    <Section title="Connect GitHub">
      <Stack>
        <Text size="sm">GitHub asks you for three things, one after another:</Text>
        <Points type="ordered" size="sm" spacing={4}>
          <Points.Item>Create an app. It belongs to you, and nobody else gets a key to it.</Points.Item>
          <Points.Item>Allow it to act for you.</Points.Item>
          <Points.Item>Choose the repositories that it may use.</Points.Item>
        </Points>
        <Checkbox
          label="All my personal sandboxes may use it, also later ones"
          description="Any code in there can then read and change every repository that you choose, and open, approve and merge pull requests there."
          checked={personal}
          onChange={(event) => setPersonal(event.currentTarget.checked)}
        />
        <Checkbox
          label="It may change GitHub Actions workflows"
          description="Without this, GitHub refuses a push that changes a file in .github/workflows."
          checked={workflows}
          onChange={(event) => setWorkflows(event.currentTarget.checked)}
        />
        <Limits />
        <Text size="sm" c="dimmed">
          If a page at GitHub doesn't lead you back here, this server may be slow or off. Reload that page once it runs again.
        </Text>
        <Group>
          <Button loading={connect.isPending || connect.isSuccess} onClick={() => connect.mutate()}>
            Connect GitHub
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

/** GitHub only takes a new app from a form that the browser sends. */
export function send(address: string, manifest: string) {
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

function Connection({ connection }: { connection: GitConnection }) {
  const { account, signedIn, authorName, authorEmail } = connection
  const path = `/git-connections/${connection.id}`
  const signIn = useChange(() => request<{ address: string }>("POST", `${path}/sign-in`), {
    done: ({ address }) => location.assign(address),
  })
  const disconnect = useChange(() => request<Ended>("DELETE", path), {
    done: ({ ended }) =>
      modals.open({
        title: "GitHub is disconnected",
        children: (
          <Text size="sm" role="alert">
            {ended ? "The login doesn't work any more." : STILL_WORKS} The app that you created is still at GitHub. If you don't
            need it, <Outside to={connection.deleteAt}>delete it there</Outside>.
          </Text>
        ),
      }),
  })
  const askToDisconnect = () =>
    confirm({
      title: "Disconnect GitHub?",
      text: "This ends the login at GitHub, so git and gh in your sandboxes can't use it any more. Your sessions go on without it.",
      action: "Disconnect",
      run: () => disconnect.mutate(),
    })
  return (
    <>
      {!signedIn && (
        <Alert color="yellow" title={account ? "Sign in to GitHub again" : "You haven't finished"}>
          <Stack gap="sm" align="flex-start">
            {account
              ? "The login has ended, so your sandboxes can't use it right now."
              : "The app exists, but it may not act for you yet."}
            <Button size="xs" loading={signIn.isPending || signIn.isSuccess} onClick={() => signIn.mutate()}>
              Sign in to GitHub
            </Button>
          </Stack>
        </Alert>
      )}
      <Section
        title={connection.name}
        action={
          <Button size="xs" color="red" variant="light" loading={disconnect.isPending} onClick={askToDisconnect}>
            Disconnect
          </Button>
        }
      >
        <Stack>
          <Facts
            facts={[
              ["Account", account ?? "Unknown until you sign in"],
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
          <Limits />
        </Stack>
      </Section>
      {signedIn && <Reach connection={connection} />}
      {account && <Sandboxes connection={connection} />}
    </>
  )
}

function Reach({ connection }: { connection: GitConnection }) {
  const reach = useApi<GitReach>(`/git-connections/${connection.id}/repositories`, 60)
  const { data, error } = reach
  return (
    <Section
      title="What it reaches"
      about="As GitHub says right now. You choose this there."
      action={
        <Button size="xs" variant="default" component="a" href={connection.chooseAt} target="_blank" rel="noreferrer">
          Choose repositories
        </Button>
      }
    >
      {error ? (
        <Alert color="yellow" role="alert" title="Unknown">
          {error.message}
        </Alert>
      ) : !data ? (
        <Loader size="sm" aria-label="Asking GitHub" />
      ) : data.accounts.length === 0 ? (
        <Empty>Nothing yet. Choose repositories at GitHub, then come back to this page.</Empty>
      ) : (
        <Stack gap="sm">
          {data.accounts.map(({ name, all, workflows }) => (
            <Text key={name} size="sm">
              {all ? `All repositories of ${name}, also later ones.` : `Only chosen repositories of ${name}.`}{" "}
              {workflows ? "It may change workflows." : "It can't change workflows."}
            </Text>
          ))}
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

function Sandboxes({ connection }: { connection: GitConnection }) {
  const change = useChange(
    (personal: boolean) => request<Ended>("PATCH", `/git-connections/${connection.id}`, { personal }),
    { done: tellIfStillWorks },
  )
  return (
    <Section
      title="Sandboxes that may use it"
      about="Any code in these can read and change every repository that the connection reaches, and open, approve and merge pull requests there. Turning one off counts at once, also while it runs."
    >
      <Setting title="All my personal sandboxes" about="Also later ones, unless you turn one off below.">
        <Switch
          aria-label="All my personal sandboxes"
          checked={connection.personal}
          disabled={change.isPending}
          onChange={(event) => change.mutate(event.currentTarget.checked)}
        />
      </Setting>
      {connection.sandboxes.map((sandbox) => (
        <Setting
          key={sandbox.id}
          title={sandbox.personal ? `Your sandbox on ${sandbox.machineName}` : sandbox.title || sandbox.name}
          about={sandbox.personal ? "Personal" : `On ${sandbox.machineName}`}
        >
          <GitSwitch
            connection={connection.id}
            sandbox={sandbox.id}
            allowed={sandbox.allowed}
            label={sandbox.personal ? `Your sandbox on ${sandbox.machineName}` : sandbox.title || sandbox.name}
          />
        </Setting>
      ))}
      <Text size="sm" c="dimmed" mt="sm">
        A session can also start from one of your private repositories in a sandbox that isn't on here. That sandbox can only read
        this one, and only while it copies it.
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
