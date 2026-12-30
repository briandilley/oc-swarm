import { Alert, Anchor, Badge, Button, Center, Divider, Group, Loader, Paper, PasswordInput, Stack, Table, Text, TextInput, Title } from "@mantine/core"
import { useForm } from "@mantine/form"
import { useDocumentTitle } from "@mantine/hooks"
import type { ReactNode } from "react"
import { Link, useLocation, useNavigate } from "react-router"

import { client, type FoundAccount, Problem, request, type SignIn, type Status, useApi, useChange } from "../api"
import { List, Loaded, Page, Trouble, When } from "../parts"
import { canUsePasskeys, create, prove } from "../passkeys"
import { leave, leaveToSignIn, problemText, useReturned } from "../provider"
import { PhoneWaits } from "./phone-waits"

const SHORTEST_PASSWORD = 12

export function Card({ title, about, children }: { title: string; about?: ReactNode; children?: ReactNode }) {
  useDocumentTitle(`${title} · OpenCode Swarm`)
  return (
    <Center component="main" mih="100vh" p="md">
      <Paper withBorder p="xl" w="100%" maw={420}>
        <Text size="sm" c="dimmed" mb="xs">
          OpenCode Swarm
        </Text>
        <Title order={1} size="h2">
          {title}
        </Title>
        {about && (
          <Text mt={6} c="dimmed">
            {about}
          </Text>
        )}
        {children}
      </Paper>
    </Center>
  )
}

export const NotSetUp = () => (
  <Card
    title="This server isn't set up yet"
    about="Open the setup link that the server printed in its log when it started."
  />
)

/** What only works at another address of this server. */
const Elsewhere = ({ what, at, path = "" }: { what: string; at: string; path?: string }) => (
  <Text size="sm" c="dimmed">
    To {what}, open{path && " this link at"}{" "}
    <Anchor href={at + path} inherit style={{ overflowWrap: "anywhere" }}>
      {at}
    </Anchor>
    .
  </Text>
)

export function SignInPage({ status: { closed, passkeysAt, signInProvider } }: { status: Status }) {
  const navigate = useNavigate()
  const { pathname, search } = useLocation()
  const form = useForm({ initialValues: { username: "", password: "" } })
  const done = () => pathname === "/sign-in" && navigate("/", { replace: true })
  const signIn = useChange((values: typeof form.values) => request("POST", "/sign-in", values), { quiet: true, done })
  const withPasskey = useChange(() => prove("/sign-in/passkey"), { quiet: true, done })
  const withProvider = useChange(() => leaveToSignIn(pathname, search), { quiet: true })
  const returned = useReturned()
  const provider = signInProvider?.name ?? "the sign-in provider"
  const elsewhere = (at: string | undefined | null) => at && at !== location.origin
  let problem = problemText(returned.problem, provider)
  // Nobody can tell any more what they had left for.
  if (returned.problem === "expired") problem += " If you came with a sign-in link, open that link again."
  if (["canceled", "silent", "wrong"].includes(returned.problem ?? "")) problem += " You can also sign in another way."
  const error = (signIn.error ?? withPasskey.error ?? withProvider.error)?.message ?? problem
  /** Before another try, so that only its problem shows. */
  const start = () => {
    for (const one of [signIn, withPasskey, withProvider]) one.reset()
    returned.forget()
  }
  return (
    <Card
      title="Sign in"
      about={
        closed &&
        "This server was restored from a backup. Until an administrator has opened it, only administrators can sign in."
      }
    >
      <form
        onSubmit={form.onSubmit((values) => {
          start()
          signIn.mutate(values)
        })}
      >
        <Stack mt="lg">
          {error && (
            <Alert color="red" role="alert">
              {error}
            </Alert>
          )}
          <TextInput
            label="Username"
            required
            withAsterisk={false}
            autoFocus
            autoComplete="username"
            autoCapitalize="none"
            spellCheck={false}
            {...form.getInputProps("username")}
          />
          <PasswordInput
            label="Password"
            required
            withAsterisk={false}
            autoComplete="current-password"
            {...form.getInputProps("password")}
          />
          <Button type="submit" loading={signIn.isPending}>
            Sign in
          </Button>
          {(canUsePasskeys(passkeysAt) || signInProvider?.at === location.origin) && <Divider label="or" />}
          {canUsePasskeys(passkeysAt) && (
            <Button
              variant="default"
              loading={withPasskey.isPending}
              onClick={() => {
                start()
                withPasskey.mutate()
              }}
            >
              Sign in with a passkey
            </Button>
          )}
          {signInProvider?.at === location.origin && (
            <WithProvider
              verb="Sign in with"
              name={signInProvider.name}
              loading={withProvider.isPending}
              onClick={() => {
                start()
                withProvider.mutate()
              }}
            />
          )}
          {passkeysAt && elsewhere(passkeysAt) && <Elsewhere what="use a passkey" at={passkeysAt} />}
          {signInProvider && elsewhere(signInProvider.at) && (
            <Elsewhere what={`sign in with ${signInProvider.name}`} at={signInProvider.at} />
          )}
        </Stack>
      </form>
    </Card>
  )
}

/** Its name can be long, and takes more lines then. */
export const WithProvider = ({ verb, name, ...props }: { verb: string; name: string; loading: boolean; onClick: () => void }) => (
  <Button variant="default" h="auto" mih={36} py={6} styles={{ label: { whiteSpace: "normal", overflowWrap: "anywhere" } }} {...props}>
    {verb} {name}
  </Button>
)

/** What a new password has to be. The server checks it too. */
export const PASSWORD_RULES = {
  password: (value: string) =>
    [...value].length < SHORTEST_PASSWORD ? `Use at least ${SHORTEST_PASSWORD} characters.` : null,
  repeated: (value: string, all: { password: string }) =>
    value === all.password ? null : "The two passwords don't match.",
}

export const NewPassword = ({ field }: { field: (name: "password" | "repeated") => object }) => (
  <>
    <PasswordInput
      label="Password"
      description={`At least ${SHORTEST_PASSWORD} characters`}
      required
      withAsterisk={false}
      autoComplete="new-password"
      {...field("password")}
    />
    <PasswordInput
      label="Repeat password"
      required
      withAsterisk={false}
      autoComplete="new-password"
      {...field("repeated")}
    />
  </>
)

/** Where a private link leads: the first administrator, or someone invited. */
export function SetUp({ status }: { status: Status | undefined }) {
  const passkeysAt = status?.passkeysAt ?? null
  const { pathname } = useLocation()
  const navigate = useNavigate()
  const path = `/setup/${encodeURIComponent(pathname.slice("/setup/".length))}`
  const invitation = useApi<{ username: string | null; startsOver: boolean }>(path, 60 * 60)
  const form = useForm({
    initialValues: { username: "", password: "", repeated: "" },
    validate: PASSWORD_RULES,
  })
  const options = {
    quiet: true,
    done: () => {
      client.clear()
      navigate("/", { replace: true })
    },
  }
  const save = useChange(
    ({ username, password }: typeof form.values) => request("POST", path, { username, password }),
    options,
  )
  const usePasskey = useChange(async () => {
    const credential = await create(`${path}/passkey`, { username: form.values.username })
    await request("POST", `${path}/passkey`, { name: browser(navigator.userAgent), credential })
  }, options)
  const useProvider = useChange(() => leave(`${path}/provider/start`), { quiet: true })
  const error = save.error ?? usePasskey.error ?? useProvider.error
  /** Before another try, so that only its problem shows. */
  const start = () => {
    for (const one of [save, usePasskey, useProvider]) one.reset()
  }

  if (invitation.isPending)
    return (
      <Center h="100vh">
        <Loader aria-label="Loading" />
      </Center>
    )
  if (!invitation.data) {
    if (invitation.error instanceof Problem && invitation.error.status === 404)
      return (
        <Card title="This link doesn't work" about={invitation.error.message}>
          <Button mt="lg" variant="default" component="a" href="/">
            Go to sign in
          </Button>
        </Card>
      )
    return <Trouble error={invitation.error} retry={() => invitation.refetch()} />
  }

  const invited = invitation.data.username
  // Nobody has connected one before the first administrator is there.
  const provider = invited ? status?.signInProvider : null
  const providerWorks = provider?.at === location.origin
  return (
    <Card
      title={invited ? "Choose how you sign in" : "Set up this server"}
      about={
        invited ? (
          <>
            You'll sign in as <strong>{invited}</strong>.
            {invitation.data.startsOver && ` ${startsOver(status?.signInProvider != null)}`}
          </>
        ) : (
          "Choose how you'll sign in. You'll be the first administrator."
        )
      }
    >
      <form
        onSubmit={form.onSubmit((values) => {
          start()
          save.mutate(values)
        })}
      >
        <Stack mt="lg">
          {error && (
            <Alert color="red" role="alert">
              {error.message}
            </Alert>
          )}
          {invited ? (
            // Lets password managers save the username too.
            <input type="text" value={invited} autoComplete="username" readOnly hidden />
          ) : (
            <TextInput
              label="Username"
              required
              withAsterisk={false}
              autoFocus
              maxLength={32}
              autoComplete="username"
              autoCapitalize="none"
              spellCheck={false}
              {...form.getInputProps("username")}
            />
          )}
          {canUsePasskeys(passkeysAt) ? (
            <>
              <Button
                loading={usePasskey.isPending}
                onClick={() => {
                  start()
                  usePasskey.mutate()
                }}
              >
                Use a passkey
              </Button>
              <Text size="sm" c="dimmed">
                Your device, password manager or security key signs you in. There's nothing to remember.
              </Text>
            </>
          ) : (
            passkeysAt &&
            passkeysAt !== location.origin && <Elsewhere what="use a passkey instead" at={passkeysAt} path={pathname} />
          )}
          {provider &&
            (providerWorks ? (
              <WithProvider
                verb="Use"
                name={provider.name}
                loading={useProvider.isPending}
                onClick={() => {
                  start()
                  useProvider.mutate()
                }}
              />
            ) : (
              <Elsewhere what={`use ${provider.name} instead`} at={provider.at} path={pathname} />
            ))}
          {(canUsePasskeys(passkeysAt) || providerWorks) && <Divider label="or choose a password" />}
          <NewPassword field={form.getInputProps} />
          <Button type="submit" variant={canUsePasskeys(passkeysAt) ? "default" : "filled"} loading={save.isPending}>
            {invited ? "Save and sign in" : "Create administrator"}
          </Button>
        </Stack>
      </form>
    </Card>
  )
}

const startsOver = (accounts: boolean) =>
  `Your earlier password and passkeys stop working${accounts ? ", and so does an account that you linked. You're" : ", and you're"} signed out everywhere else.`

/** Where someone who left with a sign-in link comes back from the sign-in provider. The address doesn't have the link
 * any more, because nobody else should see it. */
export function AccountForLink({ provider = "the sign-in provider" }: { provider: string | undefined }) {
  const navigate = useNavigate()
  const { problem } = useReturned()
  const found = useApi<FoundAccount & { username: string; startsOver: boolean }>(problem ? undefined : "/setup-account", 60)
  const agree = useChange(() => request("POST", "/setup-account", null), {
    quiet: true,
    done: () => {
      client.clear()
      navigate("/", { replace: true })
    },
  })
  const again = "Open the same sign-in link again. It still works."
  if (problem)
    return (
      <Card title="That didn't work yet" about={problemText(problem, provider)}>
        <Text mt="md">{again} You can also choose a password or passkey there.</Text>
      </Card>
    )
  if (found.isPending)
    return (
      <Center h="100vh">
        <Loader aria-label="Loading" />
      </Center>
    )
  if (!found.data) {
    if (!(found.error instanceof Problem)) return <Trouble error={found.error} retry={() => found.refetch()} />
    if (found.error.status === 404) return <Card title="This link doesn't work" about={found.error.message} />
    // Whoever came back too late, or only loaded this page again after they were done.
    if (found.error.status < 500)
      return (
        <Card title="Open your sign-in link again" about="You took too long, or have already finished.">
          <Text mt="md">If you haven't chosen yet how you sign in, the same link still works. Otherwise, sign in.</Text>
          <Button mt="lg" variant="default" component="a" href="/">
            Go to sign in
          </Button>
        </Card>
      )
    return <Trouble error={found.error} retry={() => found.refetch()} />
  }
  const { username, name } = found.data
  return (
    <Card
      title="Is this your account?"
      about={
        <>
          You'll sign in as <strong>{username}</strong> with this account at {found.data.provider}.
          {found.data.startsOver && ` ${startsOver(true)}`}
        </>
      }
    >
      <Stack mt="lg">
        {agree.error && (
          <Alert color="red" role="alert">
            {agree.error.message}
          </Alert>
        )}
        <AccountName name={name} />
        <Button loading={agree.isPending} onClick={() => agree.mutate()}>
          Yes, use this account
        </Button>
        <Text size="sm" c="dimmed">
          If it isn't yours, sign out at {found.data.provider}. Then open the same sign-in link again. It still works.
        </Text>
      </Stack>
    </Card>
  )
}

/** What the provider calls the account that someone came back with. */
export const AccountName = ({ name }: { name: string | null }) => (
  <Group gap="xs" wrap="nowrap">
    <Text c="dimmed">Account</Text>
    <Text fw={600} style={{ overflowWrap: "anywhere" }}>
      {name ?? "The provider doesn't say its name"}
    </Text>
  </Group>
)

export function SignIns({ status }: { status: Status }) {
  const signIns = useApi<SignIn[]>("/sign-ins")
  const end = useChange((id: string) => request("DELETE", `/sign-ins/${id}`))
  return (
    <Page
      title="Where you're signed in"
      about="Sign out any browser or device you don't recognize."
      action={
        <Group gap="xs">
          {status.phones && (
            <Button component={Link} to="/phones/add" variant="default">
              Add a phone
            </Button>
          )}
          <Button component={Link} to="/device" variant="default">
            Connect a device
          </Button>
        </Group>
      }
    >
      {status.phones && <PhoneWaits status={status} />}
      <Loaded query={signIns}>
        {(all) => (
          <List head={["Browser or device", "Signed in", "Last used", ""]} minWidth={560}>
            {all.map((one) => (
              <Table.Tr key={one.id}>
                <Table.Td>
                  {one.device === null ? (
                    browser(one.userAgent)
                  ) : (
                    <>
                      <Text inherit style={{ overflowWrap: "anywhere" }}>
                        {one.device}
                      </Text>
                      <Text size="sm" c="dimmed">
                        {one.phone ? "OpenCode Mobile" : "OpenCode"}
                        {one.notified && ", gets notifications"}
                        {one.unencrypted && ", without encryption"}
                      </Text>
                    </>
                  )}
                </Table.Td>
                <Table.Td>
                  <When at={one.createdAt} />
                </Table.Td>
                <Table.Td>
                  <When at={one.lastUsedAt} />
                </Table.Td>
                <Table.Td ta="right">
                  {one.current ? (
                    <Badge variant="light">This browser</Badge>
                  ) : (
                    <Button
                      size="xs"
                      variant="default"
                      aria-label={one.device === null ? undefined : `Sign out ${one.device}`}
                      onClick={() => end.mutate(one.id)}
                    >
                      Sign out
                    </Button>
                  )}
                </Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
      </Loaded>
    </Page>
  )
}

/** Turns a browser's long self-description into something like "Firefox on macOS". */
export function browser(userAgent: string) {
  const find = (names: [string, string][]) => names.find(([mark]) => userAgent.includes(mark))?.[1]
  // Order matters: Edge also claims to be Chrome, and Chrome to be Safari.
  const name = find([
    ["Edg", "Edge"],
    ["Firefox/", "Firefox"],
    ["Chrome/", "Chrome"],
    ["Safari/", "Safari"],
  ])
  const system = find([
    ["iPhone", "iPhone"],
    ["iPad", "iPad"],
    ["Android", "Android"],
    ["Mac OS X", "macOS"],
    ["Windows", "Windows"],
    ["Linux", "Linux"],
  ])
  return [name, system].filter(Boolean).join(" on ") || "Unknown browser"
}
