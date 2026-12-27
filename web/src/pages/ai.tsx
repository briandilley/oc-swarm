import { Alert, Badge, Button, Group, Loader, Menu, PasswordInput, Select, Stack, Table, Text, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { IconDots } from "@tabler/icons-react"
import { useMutation } from "@tanstack/react-query"
import { type ReactNode, useEffect, useRef, useState } from "react"

import { type AiConnection, client, type Provider, request, useApi, useChange } from "../api"
import { confirm, Empty, List, Loaded, NameForm, openForm, Page, When } from "../parts"

const PROVIDERS: { value: Provider; label: string; keys?: string }[] = [
  { value: "anthropic", label: "Anthropic", keys: "platform.claude.com" },
  { value: "openai", label: "OpenAI", keys: "platform.openai.com" },
  { value: "openrouter", label: "OpenRouter", keys: "openrouter.ai" },
  { value: "compatible", label: "Other, compatible with OpenAI" },
]
const find = (provider: Provider) => PROVIDERS.find(({ value }) => value === provider)

export function AiConnections() {
  const connections = useApi<AiConnection[]>("/ai-connections", 30)
  const [added, setAdded] = useState<string>()
  return (
    <Page
      title="AI connections"
      about="Agents use these to run AI models for you. Only you can see or use them, and administrators can't tell that you have any."
      action={
        <Button size="xs" onClick={() => openForm("Add an AI connection", <AddForm added={setAdded} />)}>
          Add connection
        </Button>
      }
    >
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
    </Page>
  )
}

function Connection({ connection, isNew }: { connection: AiConnection; isNew: boolean }) {
  const { name, provider, address } = connection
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
              Nothing new can use it, but {maybeOn.join(" and ")} couldn't confirm that it forgot the key. An agent there may
              use the key until the machine is back, or until it stops because it can't reach the server. To end that now,{" "}
              {revoke}. The server keeps an encrypted copy until the machine is back, only to take the key out of what the
              agent still has to say.
            </Text>
          ),
        })
    },
  })
  const checked = useRef(false)
  useEffect(() => {
    if (isNew && !checked.current) check.mutate()
    checked.current = true
  }, [isNew, check])

  const rename = () =>
    openForm(
      `Rename ${name}`,
      <NameForm
        label="Name"
        button="Save"
        initial={name}
        save={async (name) => {
          await request("PATCH", path, { name })
          modals.closeAll()
          await client.invalidateQueries()
        }}
      />,
    )
  return (
    <Table.Tr>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{name}</Table.Td>
      <Table.Td style={{ overflowWrap: "anywhere" }}>{address ?? service?.label}</Table.Td>
      <Table.Td>
        <When at={connection.createdAt} />
      </Table.Td>
      <Table.Td maw={260}>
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
              <Button size="xs" variant="default" px={8} aria-label={`More for ${name}`} loading={disconnect.isPending}>
                <IconDots size={16} />
              </Button>
            </Menu.Target>
            <Menu.Dropdown>
              <Menu.Item onClick={rename}>Rename</Menu.Item>
              <Menu.Item
                color="red"
                onClick={() =>
                  confirm({
                    title: `Disconnect ${name}?`,
                    text: `Agents that use it stop, and what they were doing isn't finished. You can choose another connection for their sessions. This deletes the key here. It keeps working elsewhere until you also ${revoke}.`,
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
  const save = useChange(
    () => request<{ id: string }>("POST", "/ai-connections", { name, provider, address, key }),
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
          required
          // Password managers would offer to save it, or fill in the wrong one.
          autoComplete="off"
          data-1p-ignore
          data-lpignore="true"
        />
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Add and check
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
