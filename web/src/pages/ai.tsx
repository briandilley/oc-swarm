import { Alert, Anchor, Badge, Button, Group, List as MantineList, Loader, Menu, PasswordInput, Select, Stack, Switch, Table, Text, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { IconDots } from "@tabler/icons-react"
import { useMutation } from "@tanstack/react-query"
import { type ReactNode, useEffect, useRef, useState } from "react"
import { Link } from "react-router"

import { DISCONNECT, PRIVACY, RULES, TERMS } from "../../../plugin/src/chatgpt"
import { inList } from "../../../plugin/src/computers"
import {
  type AiConnection,
  type ChatgptPlan,
  type ClaudePlan,
  client,
  type Provider,
  request,
  type UnconfirmedSignOut,
  useApi,
  useChange,
} from "../api"
import { confirm, Empty, List, Loaded, NameForm, openForm, Page, Section, When } from "../parts"

const PROVIDERS: { value: Provider; label: string; keys?: string }[] = [
  { value: "anthropic", label: "Anthropic", keys: "platform.claude.com" },
  { value: "openai", label: "OpenAI", keys: "platform.openai.com" },
  { value: "openrouter", label: "OpenRouter", keys: "openrouter.ai" },
  { value: "compatible", label: "Other, compatible with OpenAI" },
]

/** The swarm leaves shorter keys in chats, because they would match too much. */
const SHORTEST_REMOVED = 8
/** Only letters, maybe in several parts and with a short number at the end. Keys of services have more digits. */
const WORD = /^[a-z]+(?:[-_.][a-z]+)*[-_.]?\d{0,4}$/i
const LONGEST_WORD = 30
const looksLikeAWord = (key: string) => key.length >= SHORTEST_REMOVED && key.length <= LONGEST_WORD && WORD.test(key)

const find = (provider: Provider) => PROVIDERS.find(({ value }) => value === provider)

export function AiConnections() {
  const connections = useApi<AiConnection[]>("/ai-connections", 30)
  const plans = useApi<ClaudePlan[]>("/claude-plans", 5)
  const accounts = useApi<ChatgptPlan[]>("/chatgpt-plans", 5)
  const unconfirmed = useApi<UnconfirmedSignOut[]>("/chatgpt-sign-outs", 5)
  const [added, setAdded] = useState<string>()
  return (
    <Page
      title="AI connections"
      about={
        <>
          Agents use these to run AI models for you. Only you can see or use them. Once you use one, administrators see
          its AI service and model for each day, with tokens and an estimated cost, but never its name, address or key.
          If the service has an address of its own, they see neither the model nor which service it is. Your{" "}
          <Anchor component={Link} to="/usage" inherit>
            usage page
          </Anchor>{" "}
          shows exactly what they see.
        </>
      }
      action={
        <Button size="xs" onClick={() => openForm("Add an AI connection", <AddForm added={setAdded} />)}>
          Add connection
        </Button>
      }
    >
      {unconfirmed.data?.map((one) => (
        <Unconfirmed key={one.id} one={one} />
      ))}
      <Loaded query={connections}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No connections yet. Add one with an API key from a service you use.</Empty>
          ) : (
            <List head={["Name", "Service", "Added", "Key", ""]} minWidth={640}>
              {all.map((connection) => (
                <Connection key={connection.id} connection={connection} isNew={connection.id === added} />
              ))}
            </List>
          )
        }
      </Loaded>
      {plans.data && (
        <Section
          title="Your Claude plans"
          about="Where you use Claude Code with your own plans, such as Pro or Max. Your logins stay on those computers, and only your agents there can use them. Each session uses only the plan that you choose for it."
          action={
            <Button size="xs" variant="default" component={Link} to="/ai/claude">
              Sign in to Claude
            </Button>
          }
        >
          {plans.data.length === 0 ? (
            <Empty>You aren't signed in to Claude anywhere.</Empty>
          ) : (
            <List head={["Name", "Machines", "Status", ""]} minWidth={560}>
              {plans.data.map((plan) => (
                <Plan key={plan.id} plan={plan} />
              ))}
            </List>
          )}
        </Section>
      )}
      {accounts.data && (
        <Section
          title="Your ChatGPT accounts"
          about="Where you use your own ChatGPT plans. Your logins stay on those computers, and only your agents there can use them. Each session uses only the account that you choose for it."
          action={
            <Button size="xs" variant="default" component={Link} to="/ai/chatgpt">
              Sign in to ChatGPT
            </Button>
          }
        >
          {accounts.data.length === 0 ? (
            <Empty>You aren't signed in to ChatGPT anywhere.</Empty>
          ) : (
            <List head={["Name", "Machines", "Status", ""]} minWidth={560}>
              {accounts.data.map((plan) => (
                <Account key={plan.id} plan={plan} />
              ))}
            </List>
          )}
        </Section>
      )}
    </Page>
  )
}

/** What people have to know before they sign in to a ChatGPT account anywhere. */
export function BeforeChatgpt() {
  return (
    <Alert color="blue" title="Before you sign in">
      <MantineList size="sm" spacing="xs">
        {RULES.map((rule) => (
          <MantineList.Item key={rule}>{rule}</MantineList.Item>
        ))}
        <MantineList.Item>
          Read{" "}
          <Anchor href={TERMS} target="_blank" rel="noreferrer" inherit>
            OpenAI's terms for this
          </Anchor>{" "}
          and{" "}
          <Anchor component={Link} to={PRIVACY} inherit>
            what happens with your data
          </Anchor>
          .
        </MantineList.Item>
      </MantineList>
    </Alert>
  )
}

/** Stays until the person says that they took care of it, because nobody else can. */
function Unconfirmed({ one }: { one: UnconfirmedSignOut }) {
  const settle = useChange(() => request("DELETE", `/chatgpt-sign-outs/${one.id}`))
  return (
    <Alert color="yellow" title={`OpenAI didn't confirm that you signed out of ${one.name}`} style={{ overflowWrap: "anywhere" }}>
      <Stack gap="xs" align="flex-start">
        <Text size="sm">
          Your login was deleted on its computer (<When at={one.at} />), so no agent can use it any more. But OpenAI
          couldn't be reached, or didn't accept it, so the login may still count there.
        </Text>
        <Text size="sm">To end it there too: {DISCONNECT}</Text>
        <Button size="xs" variant="default" loading={settle.isPending} onClick={() => settle.mutate()} aria-label={`I ended ${one.name} in ChatGPT`}>
          I ended it in ChatGPT
        </Button>
      </Stack>
    </Alert>
  )
}

/** Whether someone began to sign in and still can go on. */
export const isUnfinished = ({ preparing, canSignIn }: ChatgptPlan) => preparing || canSignIn

/** Where people see what they used, and set limits. */
export const USAGE = "https://chatgpt.com/settings/usage"

/** Whether a ChatGPT account can be used, and why not. */
export function AccountState({ plan }: { plan: ChatgptPlan }) {
  const [label, color] = plan.signingOut
    ? ["Signing out", "gray"]
    : isUnfinished(plan)
      ? ["Not finished", "blue"]
      : !plan.signedIn
        ? ["Not signed in", "gray"]
        : plan.problem
          ? ["Can't be used", "yellow"]
          : plan.limited
            ? ["Limit reached", "yellow"]
            : ["Signed in", "green"]
  return (
    <>
      <Badge variant="light" color={color}>
        {label}
      </Badge>
      <Text size="sm" mt={4}>
        {plan.signingOut ? (
          `Your login is still on that computer. It is deleted as soon as the computer is online and has room to do that. If you can't wait: ${DISCONNECT}`
        ) : plan.problem ? (
          plan.problem
        ) : plan.limited ? (
          <>
            OpenAI doesn't say until when, but you can look at{" "}
            <Anchor href={USAGE} target="_blank" rel="noreferrer" inherit>
              your usage in ChatGPT
            </Anchor>
            . You can still send prompts. Once an agent answers one, the limit is over.
          </>
        ) : null}
      </Text>
    </>
  )
}

function Account({ plan }: { plan: ChatgptPlan }) {
  const { name } = plan
  const signOut = useChange(() => request("DELETE", `/chatgpt-plans/${plan.id}`))
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{machinesOf(plan) || "None that you can use"}</Table.Td>
      <Table.Td maw={320}>
        <AccountState plan={plan} />
      </Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          {!plan.signedIn && !plan.signingOut && (
            <Button size="xs" component={Link} to={`/ai/chatgpt/${plan.id}`} aria-label={`${isUnfinished(plan) ? "Go on with" : "Sign in to"} ${name}`}>
              {isUnfinished(plan) ? "Go on" : "Sign in"}
            </Button>
          )}
          <Button size="xs" variant="default" aria-label={`Rename ${name}`} onClick={() => rename(plan)}>
            Rename
          </Button>
          {!plan.signingOut && (
            <Button
              size="xs"
              variant="default"
              aria-label={`${plan.signedIn ? "Sign out of" : "Remove"} ${name}`}
              loading={signOut.isPending}
              onClick={() =>
                plan.signedIn
                  ? confirm({
                      title: `Sign out of ${name}?`,
                      text: "Agents that use this account stop, and what they were doing isn't finished. You can choose another AI connection for their sessions. This ends your login at OpenAI and deletes it on that computer.",
                      action: "Sign out",
                      run: () => signOut.mutate(),
                    })
                  : signOut.mutate()
              }
            >
              {plan.signedIn ? "Sign out" : "Remove"}
            </Button>
          )}
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}

const rename = ({ id, name }: { id: string; name: string }) =>
  openForm(
    `Rename ${name}`,
    <NameForm
      label="Name"
      button="Save"
      initial={name}
      save={async (name) => {
        await request("PATCH", `/ai-connections/${id}`, { name })
        modals.closeAll()
        await client.invalidateQueries()
      }}
    />,
  )

/** What people have to know before they sign in to their Claude plan anywhere. */
export function BeforeSigningIn() {
  return (
    <Alert color="blue" title="Before you sign in">
      <MantineList size="sm" spacing="xs">
        <MantineList.Item>The plan has to be your own, and only you may use it. Don't sign in for anyone else.</MantineList.Item>
        <MantineList.Item>
          Everything that an agent reads for its work goes to Anthropic, also code and the output of commands. Your own
          agreement with Anthropic says what happens with it.
        </MantineList.Item>
        <MantineList.Item>
          The first time someone does this on a computer, it downloads Claude Code from Anthropic. That is about 260 MB and
          takes a few minutes. You sign in once for each computer, for all your machines there.
        </MantineList.Item>
      </MantineList>
    </Alert>
  )
}

/** Whether a plan can be used, and why not. */
export function PlanState({ plan }: { plan: ClaudePlan }) {
  const waits = plan.canSignIn && !plan.login
  const [label, color] = plan.signingOut
    ? ["Signing out", "gray"]
    : plan.preparing !== null
      ? ["Getting ready", "blue"]
      : waits
        ? ["Not signed in", "blue"]
        : plan.problem
          ? ["Can't be used", "yellow"]
          : plan.limitedUntil
            ? ["Limit reached", "yellow"]
            : ["Signed in", "green"]
  return (
    <>
      <Badge variant="light" color={color}>
        {label}
      </Badge>
      <Text size="sm" mt={4}>
        {plan.signingOut ? (
          "Your login is still on that computer. It is deleted as soon as the computer is online and has room to do that."
        ) : plan.preparing !== null ? (
          plan.preparing < 100 ? (
            `Claude Code is on its way to that computer, which takes a few minutes. ${plan.preparing}% has arrived.`
          ) : (
            "Claude Code has arrived and starts now."
          )
        ) : waits ? (
          "Claude Code is there and waits for you to sign in."
        ) : plan.problem ? (
          plan.problem
        ) : plan.limitedUntil ? (
          <>
            You can use it again <When at={plan.limitedUntil} />.
          </>
        ) : null}
      </Text>
    </>
  )
}

function Plan({ plan }: { plan: ClaudePlan }) {
  const { name } = plan
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{machinesOf(plan) || "None that you can use"}</Table.Td>
      <Table.Td maw={320}>
        <PlanState plan={plan} />
      </Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          {!plan.signedIn && !plan.signingOut && (
            <Button size="xs" component={Link} to={`/ai/claude/${plan.id}`} aria-label={`Sign in to ${name}`}>
              Sign in
            </Button>
          )}
          <Button size="xs" variant="default" aria-label={`Rename ${name}`} onClick={() => rename(plan)}>
            Rename
          </Button>
          {!plan.signingOut && <SignOutOfClaude plan={plan} />}
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}

/** What people see for a plan that they never named. */
export const FIRST_NAME = "Your Claude plan"
export const machinesOf = (plan: { machines: { name: string }[] }) => inList(plan.machines.map(({ name }) => name))

/** Signs out, or gives up a sign-in that has no login yet. */
export function SignOutOfClaude({ plan }: { plan: ClaudePlan }) {
  const signOut = useChange(() => request("DELETE", `/claude-plans/${plan.id}`))
  if (!plan.login)
    return (
      <Button
        size="xs"
        variant="default"
        aria-label={`Cancel signing in to ${plan.name}`}
        loading={signOut.isPending}
        onClick={() => signOut.mutate()}
      >
        Cancel
      </Button>
    )
  return (
    <Button
      size="xs"
      variant="default"
      aria-label={`Sign out of ${plan.name}`}
      loading={signOut.isPending}
      onClick={() =>
        confirm({
          title: `Sign out of ${plan.name}?`,
          text: "Agents that use this plan stop, and what they were doing isn't finished. You can choose another AI connection for their sessions. This also deletes its login and everything else that Claude Code kept for it. Your other plans stay signed in.",
          action: "Sign out",
          run: () => signOut.mutate(),
        })
      }
    >
      Sign out
    </Button>
  )
}

function Connection({ connection, isNew }: { connection: AiConnection; isNew: boolean }) {
  const { name, provider, address, hasKey, device } = connection
  const path = `/ai-connections/${connection.id}`
  const check = useMutation<{ works: boolean; message: string }, Error>({
    mutationFn: () => request("POST", `${path}/check`),
  })
  const service = find(provider)
  const revoke = `revoke it at ${service?.keys ?? "the service"}`
  const disconnect = useChange(() => request<{ maybeOn: string[] }>("DELETE", path), {
    done: ({ maybeOn }) => {
      if (maybeOn.length)
        modals.open({
          title: `${name} may still be in use`,
          children: (
            <Text size="sm" role="alert">
              Nothing new can use it, but {hasKey ? "the key" : "it"} may still be on: {maybeOn.join(", ")}. An agent there
              may use it until the server reaches it again, or until it stops because it can't reach the server.
              {hasKey &&
                ` To end that now, ${revoke}. The server may keep an encrypted copy until then, only to take the key out of what the agent still has to say.`}
            </Text>
          ),
        })
    },
  })
  const dropKey = useChange(() => request("DELETE", `${path}/key`), { done: () => check.reset() })
  const checked = useRef(false)
  useEffect(() => {
    if (isNew && !checked.current) check.mutate()
    checked.current = true
  }, [isNew, check])

  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{address ?? service?.label}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>
        <When at={connection.createdAt} />
        {device && (
          <Text size="sm" c="dimmed">
            From OpenCode on {device}
          </Text>
        )}
      </Table.Td>
      <Table.Td maw={260}>
        {!hasKey && <Text size="sm">Needs no key</Text>}
        <Result check={check} />
      </Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          <Button
            size="xs"
            variant="default"
            loading={check.isPending}
            aria-label={`Check ${name}`}
            onClick={() => check.mutate()}
          >
            Check
          </Button>
          <Menu position="bottom-end">
            <Menu.Target>
              <Button size="xs" variant="default" px={8} aria-label={`More for ${name}`} loading={disconnect.isPending || dropKey.isPending}>
                <IconDots size={16} />
              </Button>
            </Menu.Target>
            <Menu.Dropdown>
              <Menu.Item onClick={() => rename(connection)}>Rename</Menu.Item>
              {hasKey && provider === "compatible" && (
                <Menu.Item
                  onClick={() =>
                    confirm({
                      title: `Use ${name} without a key?`,
                      text: `This deletes the key here, and your agents go on without it. From then on, the swarm doesn't take it out of your chats any more. If it was a real key, first ${revoke}. Older chats stay as they are.`,
                      action: "Delete the key",
                      run: () => dropKey.mutate(),
                    })
                  }
                >
                  It needs no key
                </Menu.Item>
              )}
              <Menu.Item
                color="red"
                onClick={() =>
                  confirm({
                    title: `Disconnect ${name}?`,
                    text: `Agents that use it stop, and what they were doing isn't finished. You can choose another connection for their sessions.${hasKey ? ` This deletes the key here. It keeps working elsewhere until you also ${revoke}.` : ""}`,
                    action: "Disconnect",
                    run: () => disconnect.mutate(),
                  })
                }
              >
                Disconnect
              </Menu.Item>
            </Menu.Dropdown>
          </Menu>
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}

function Result({ check }: { check: { isPending: boolean; data?: { works: boolean; message: string }; error: Error | null } }) {
  if (check.isPending) return <Loader size="xs" aria-label="Checking" />
  const problem = check.error?.message
  if (!check.data && !problem)
    return (
      <Text size="sm" c="dimmed">
        Not checked
      </Text>
    )
  const works = check.data?.works ?? false
  return (
    <>
      <Badge variant="light" color={works ? "green" : "red"}>
        {works ? "Accepted" : "Problem"}
      </Badge>
      <Text size="sm" mt={4}>
        {problem ?? check.data?.message}
      </Text>
    </>
  )
}

function AddForm({ added }: { added: (id: string) => void }) {
  const [provider, setProvider] = useState<Provider>("anthropic")
  const [name, setName] = useState("")
  const [address, setAddress] = useState("")
  const [key, setKey] = useState("")
  const [noKey, setNoKey] = useState(false)
  const needsNoKey = provider === "compatible" && noKey
  const save = useChange(
    () => request<{ id: string }>("POST", "/ai-connections", { name, provider, address, key: needsNoKey ? "" : key, needsNoKey }),
    {
      quiet: true,
      done: ({ id }) => {
        added(id)
        modals.closeAll()
      },
    },
  )
  const keys = find(provider)?.keys
  const about: ReactNode = keys ? `Create one at ${keys}. It is encrypted and never shown again.` : "It is encrypted and never shown again."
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
        <Select
          label="Service"
          data={PROVIDERS.map(({ value, label }) => ({ value, label }))}
          value={provider}
          onChange={(value) => value && setProvider(value as Provider)}
          allowDeselect={false}
        />
        {provider === "compatible" && (
          <TextInput
            label="Address"
            description="Often ends in /v1. Services on your own network aren't supported yet."
            placeholder="https://api.example.com/v1"
            value={address}
            onChange={(event) => setAddress(event.currentTarget.value)}
            required
            inputMode="url"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
          />
        )}
        <TextInput
          label="Name"
          description="To tell your connections apart, such as Work or Personal."
          value={name}
          onChange={(event) => setName(event.currentTarget.value)}
          required
          maxLength={60}
          autoComplete="off"
          data-autofocus
        />
        <PasswordInput
          label="API key"
          description={about}
          value={key}
          onChange={(event) => setKey(event.currentTarget.value)}
          required={!needsNoKey}
          disabled={needsNoKey}
          // Password managers would offer to save it, or fill in the wrong one.
          autoComplete="off"
          data-1p-ignore
          data-lpignore="true"
        />
        {provider === "compatible" && (
          <Switch
            label="It needs no key"
            description="Many services that people run themselves need none."
            checked={noKey}
            onChange={(event) => setNoKey(event.currentTarget.checked)}
          />
        )}
        {!needsNoKey && looksLikeAWord(key.trim()) && (
          <Alert color="yellow" role="status" title="This key looks like an ordinary word">
            It works, but the swarm takes keys out of your chats. Wherever an agent writes this word, you see "[key
            removed]" instead, and shared tools refuse it.{" "}
            {provider === "compatible"
              ? 'If the service takes any key, turn on "It needs no key".'
              : "Check that you copied the whole key."}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Add and check
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
