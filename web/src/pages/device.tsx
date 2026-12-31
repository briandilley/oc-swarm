import { Alert, Badge, Button, Code, Group, List, Stack, Text, TextInput, Title } from "@mantine/core"
import { useState } from "react"
import { Link } from "react-router"

import { inFours } from "../../../plugin/src/text"
import { request, type Status, useApi, useChange } from "../api"
import { Page, Section } from "../parts"

type Asked = {
  code: string
  name: string
  /** Whether it is signed in already, and asks to do what is new. */
  again?: boolean
  /** The version of this page that they agreed to then. */
  agreedTo?: number
}

/** The version of what a person agrees to here. `PAGE` in `devices.rs` says when it goes up. */
const PAGE = 12

/** Where someone lets OpenCode on their computer sign in, using the code it shows. */
export function ConnectDevice() {
  const [asked, setAsked] = useState<Asked>()
  const [answered, setAnswered] = useState<{ name: string; approved: boolean }>()
  const again = () => {
    setAsked(undefined)
    setAnswered(undefined)
  }
  return (
    <Page title="Connect a device" up={[{ to: "/sign-ins", label: "Where you're signed in" }]}>
      {answered ? (
        <Answered {...answered} again={again} />
      ) : asked ? (
        <Decide asked={asked} done={(approved) => setAnswered({ name: asked.name, approved })} cancel={again} />
      ) : (
        <EnterCode done={setAsked} />
      )}
    </Page>
  )
}

function EnterCode({ done }: { done: (asked: Asked) => void }) {
  const [code, setCode] = useState("")
  const status = useApi<Status>("/status", 60)
  const fingerprint = status.data?.fingerprint
  const find = useChange(
    (code: string) => request<Omit<Asked, "code">>("POST", "/device-requests/find", { code }),
    { quiet: true, done: (found) => done({ ...found, code }) },
  )
  return (
    <Section title="Enter the code" about="OpenCode shows it after you run /swarm there. It works once, for ten minutes.">
      <form
        onSubmit={(event) => {
          event.preventDefault()
          find.mutate(code)
        }}
      >
        <Stack maw={320}>
          <TextInput
            label="Code"
            placeholder="XXXX-XXXX"
            value={code}
            error={find.error?.message}
            onChange={(event) => {
              setCode(event.currentTarget.value.toUpperCase())
              find.reset()
            }}
            required
            withAsterisk={false}
            autoFocus
            maxLength={20}
            autoComplete="off"
            autoCapitalize="characters"
            spellCheck={false}
          />
          <Group>
            <Button type="submit" loading={find.isPending}>
              Continue
            </Button>
          </Group>
        </Stack>
      </form>
      {fingerprint && (
        <Stack gap="xs" mt="xl">
          <Text size="sm">
            Before it shows a code, OpenCode may ask whether this is your server. It is if OpenCode shows the same
            fingerprint:
          </Text>
          <Code block style={{ whiteSpace: "pre-wrap" }}>
            {inFours(fingerprint)}
          </Code>
        </Stack>
      )}
    </Section>
  )
}

function Decide(props: { asked: Asked; done: (approved: boolean) => void; cancel: () => void }) {
  const { code, name, again, agreedTo = 0 } = props.asked
  const since = (page: number) => again && agreedTo < page && <New />
  const answer = useChange(
    async (approve: boolean) => {
      await request("POST", "/device-requests/answer", { code, approve, page: PAGE })
      return approve
    },
    { quiet: true, done: props.done },
  )
  return (
    <Section title={again ? "Let this device do more?" : "Let this device sign in as you?"}>
      <Stack>
        {answer.error && (
          <Alert color="red" role="alert">
            {answer.error.message}{" "}
            <Button size="compact-sm" variant="subtle" onClick={props.cancel}>
              Enter another code
            </Button>
          </Alert>
        )}
        <div>
          <Text size="sm" c="dimmed">
            It calls itself
          </Text>
          <Text size="lg" fw={600} style={{ overflowWrap: "anywhere" }}>
            {name}
          </Text>
        </div>
        {again && (
          <Alert color="blue">
            It's signed in as you already. Devices can do more since you approved it, which is marked as new below. If you refuse, it stays signed in without that.
          </Alert>
        )}
        <Alert color="yellow">
          Only allow this if you just started it yourself, on a device you trust. Other programs on it can do the same as
          you there. If someone sent you the code, refuse.
        </Alert>
        <div>
          <Title order={3} size="h5">
            It will be able to
          </Title>
          <Title order={4} fz="sm" fw={600} mt="xs">
            Work with your agents
          </Title>
          <List size="sm" mt={4}>
            <List.Item>See the machines you can use, and whether they're online</List.Item>
            <List.Item>Read all your sessions, including what agents did and wrote</List.Item>
            <List.Item>
              Read and write in the sessions of your bots, answer what they ask, and stop them. Everyone in the thread sees
              what you write there {since(11)}
            </List.Item>
            <List.Item>See which MCP servers all your devices share with your agents</List.Item>
            <List.Item>Start agents on those machines and tell them what to do</List.Item>
            <List.Item>
              Allow what those agents ask before they do it, such as running a command in their sandbox
            </List.Item>
            <List.Item>
              Let your agents work without asking, also as the default for new sessions. That stays when you sign the
              device out {since(9)}
            </List.Item>
            <List.Item>Stop agents, and see every file they changed</List.Item>
            <List.Item>
              Open ports of your sandboxes on this device, where every program and every person on it can use them
            </List.Item>
          </List>
          <Title order={4} fz="sm" fw={600} mt="sm">
            Give them things from this device
          </Title>
          <List size="sm" mt={4}>
            <List.Item>
              Put files from this device in your sessions' sandboxes, where agents and your AI services can read them
            </List.Item>
            <List.Item>
              Share MCP servers that you choose on this device, such as a browser, with your agents, which can then act
              outside their sandbox
            </List.Item>
          </List>
          <Title order={4} fz="sm" fw={600} mt="sm">
            Use your AI connections, plans and GitHub
          </Title>
          <List size="sm" mt={4}>
            <List.Item>Choose which of your AI connections agents use, which can cost you money</List.Item>
            <List.Item>
              Add an AI connection with a key from this device. It stays when you sign the device out
            </List.Item>
            <List.Item>
              Sign in to your own AI plans on a machine's host, and sign out of them. They stay when you sign the
              device out
            </List.Item>
            <List.Item>
              Connect your accounts at GitHub, let your personal sandboxes use them, and disconnect them. They stay when you sign the
              device out {since(10)}
            </List.Item>
            <List.Item>
              Start sessions from every repository that those accounts reach, also private ones, and choose the account {since(10)}
            </List.Item>
            <List.Item>
              See the names of all those repositories, and their branches. Any program on this device that can read its login can see
              them too {since(12)}
            </List.Item>
            <List.Item>Have agents work in sandboxes with their login, which can read and change all of that {since(10)}</List.Item>
            <List.Item>Use the self-hosted models that others share with you, which can make them wait</List.Item>
          </List>
        </div>
        <div>
          <Title order={3} size="h5">
            It won't be able to
          </Title>
          <List size="sm" mt={4}>
            <List.Item>See your AI keys, or rename or disconnect the connections that use them</List.Item>
            <List.Item>See your login at GitHub, or change later which sandboxes may use it</List.Item>
            <List.Item>Use administrator pages, even if you can</List.Item>
            <List.Item>Change how you sign in, or see where you're signed in to the swarm</List.Item>
            <List.Item>Connect other devices</List.Item>
          </List>
        </div>
        <Text size="sm" c="dimmed">
          It stays signed in until you sign it out, or until it isn't used for 30 days.
        </Text>
        <Group>
          <Button onClick={() => answer.mutate(true)} loading={answer.isPending && answer.variables}>
            Allow
          </Button>
          <Button variant="default" onClick={() => answer.mutate(false)} loading={answer.isPending && !answer.variables}>
            Refuse
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}

const New = () => (
  <Badge size="sm" variant="light">
    New
  </Badge>
)

function Answered({ name, approved, again }: { name: string; approved: boolean; again: () => void }) {
  return (
    <Alert color={approved ? "green" : "gray"} title={approved ? "Allowed" : "Refused"} role="status">
      <Stack align="flex-start">
        <Text size="sm" style={{ overflowWrap: "anywhere" }}>
          {approved
            ? `Go back to OpenCode on ${name}. It continues by itself within a few seconds.`
            : `${name} can't use that code any more.`}
        </Text>
        <Group>
          <Button size="xs" variant="default" component={Link} to="/sign-ins">
            See where you're signed in
          </Button>
          <Button size="xs" variant="subtle" onClick={again}>
            Connect another device
          </Button>
        </Group>
      </Stack>
    </Alert>
  )
}
