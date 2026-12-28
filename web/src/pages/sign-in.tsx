import { Alert, Badge, Button, Center, Loader, Paper, PasswordInput, Stack, Table, Text, TextInput, Title } from "@mantine/core"
import { useForm } from "@mantine/form"
import { useDocumentTitle } from "@mantine/hooks"
import type { ReactNode } from "react"
import { Link, useLocation, useNavigate } from "react-router"

import { client, Problem, request, type SignIn, useApi, useChange } from "../api"
import { List, Loaded, Page, Trouble, When } from "../parts"

const SHORTEST_PASSWORD = 12

function Card({ title, about, children }: { title: string; about?: ReactNode; children?: ReactNode }) {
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

export function SignInPage({ closed }: { closed: boolean }) {
  const navigate = useNavigate()
  const { pathname } = useLocation()
  const form = useForm({ initialValues: { username: "", password: "" } })
  const signIn = useChange((values: typeof form.values) => request("POST", "/sign-in", values), {
    quiet: true,
    done: () => pathname === "/sign-in" && navigate("/", { replace: true }),
  })
  return (
    <Card
      title="Sign in"
      about={
        closed &&
        "This server was restored from a backup. Until an administrator has opened it, only administrators can sign in."
      }
    >
      <form onSubmit={form.onSubmit((values) => signIn.mutate(values))}>
        <Stack mt="lg">
          {signIn.error && (
            <Alert color="red" role="alert">
              {signIn.error.message}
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
        </Stack>
      </form>
    </Card>
  )
}

/** Where a private link leads: the first administrator, or someone invited. */
export function SetUp() {
  const { pathname } = useLocation()
  const navigate = useNavigate()
  const path = `/setup/${encodeURIComponent(pathname.slice("/setup/".length))}`
  const invitation = useApi<{ username: string | null }>(path, 60 * 60)
  const form = useForm({
    initialValues: { username: "", password: "", repeated: "" },
    validate: {
      password: (value) =>
        [...value].length < SHORTEST_PASSWORD ? `Use at least ${SHORTEST_PASSWORD} characters.` : null,
      repeated: (value, all) => (value === all.password ? null : "The two passwords don't match."),
    },
  })
  const save = useChange(
    ({ username, password }: typeof form.values) => request("POST", path, { username, password }),
    {
      quiet: true,
      done: () => {
        client.clear()
        navigate("/", { replace: true })
      },
    },
  )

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
  return (
    <Card
      title={invited ? "Choose a password" : "Set up this server"}
      about={
        invited ? (
          <>
            You'll sign in as <strong>{invited}</strong>.
          </>
        ) : (
          "Choose how you'll sign in. You'll be the first administrator."
        )
      }
    >
      <form onSubmit={form.onSubmit((values) => save.mutate(values))}>
        <Stack mt="lg">
          {save.error && (
            <Alert color="red" role="alert">
              {save.error.message}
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
          <PasswordInput
            label="Password"
            description={`At least ${SHORTEST_PASSWORD} characters`}
            required
            withAsterisk={false}
            autoComplete="new-password"
            {...form.getInputProps("password")}
          />
          <PasswordInput
            label="Repeat password"
            required
            withAsterisk={false}
            autoComplete="new-password"
            {...form.getInputProps("repeated")}
          />
          <Button type="submit" loading={save.isPending}>
            {invited ? "Save and sign in" : "Create administrator"}
          </Button>
        </Stack>
      </form>
    </Card>
  )
}

export function SignIns() {
  const signIns = useApi<SignIn[]>("/sign-ins")
  const end = useChange((id: string) => request("DELETE", `/sign-ins/${id}`))
  return (
    <Page
      title="Where you're signed in"
      about="Sign out any browser or device you don't recognize."
      action={
        <Button component={Link} to="/device" variant="default">
          Connect a device
        </Button>
      }
    >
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
                        OpenCode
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
function browser(userAgent: string) {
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
