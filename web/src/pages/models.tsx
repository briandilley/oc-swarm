import {
  Alert,
  Anchor,
  Badge,
  Button,
  Divider,
  Group,
  NumberInput,
  PasswordInput,
  Radio,
  Select,
  Stack,
  Switch,
  Table,
  Text,
  TextInput,
} from "@mantine/core"
import { modals } from "@mantine/modals"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import { type FoundModels, type ModelHost, type ModelServer, type PersonLimits, type Protocol, request, type SharedModel, useApi, useChange } from "../api"
import { confirm, Empty, Facts, List, Loaded, openForm, Page, Section, Setting, When, withoutSlash } from "../parts"
import { type Grant, WhoCanUse } from "./access"

const PROTOCOLS: { value: Protocol; label: string }[] = [
  { value: "chat-completions", label: "OpenAI Chat Completions" },
  { value: "messages", label: "Anthropic Messages" },
  { value: "responses", label: "OpenAI Responses" },
  { value: "ollama", label: "Ollama's own API" },
]
const protocolLabel = (protocol: Protocol) => PROTOCOLS.find(({ value }) => value === protocol)?.label
/** Agents read a lot of code. */
const ENOUGH_FOR_CODING = 64_000
const tokens = (count: number) => `${count.toLocaleString()} tokens`
const SWARM_SERVER = "server"
const EVERYONE: Grant = { holder: "everyone", name: "Everyone" }

const Published = ({ model }: { model: SharedModel }) =>
  model.published ? (
    <Badge variant="light" color="green">
      Published
    </Badge>
  ) : (
    <Badge variant="light" color="gray">
      Hidden
    </Badge>
  )

/** The usual way of a form in a dialog: says what the server objects to, and closes when done. If it
 * knows what was `entered`, an objection goes away once that changes. */
function Form({ button, save, entered, children }: { button: string; save: () => Promise<unknown>; entered?: string; children: ReactNode }) {
  const saving = useChange(save, { quiet: true, done: () => modals.closeAll() })
  const { reset } = saving
  useEffect(() => reset(), [entered, reset])
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        saving.mutate()
      }}
    >
      <Stack>
        {children}
        {saving.error && (
          <Alert color="red" role="alert">
            {saving.error.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={saving.isPending}>
            {button}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

export function ModelServers({ administrator }: { administrator: boolean }) {
  const servers = useApi<ModelServer[]>("/model-servers")
  const navigate = useNavigate()
  return (
    <Page
      title="Shared models"
      about="Add a model server that you run yourself, such as vLLM, Ollama or llama.cpp, and choose who can use its models. They never see its address or key."
      action={
        <Button onClick={() => openForm("Add a model server", <ServerForm added={(id) => navigate(`/shared-models/${id}`)} />)}>
          Add model server
        </Button>
      }
    >
      <Loaded query={servers}>
        {(all) =>
          all.length === 0 ? (
            <Empty>{administrator ? "No model servers yet." : "You haven't added a model server yet."}</Empty>
          ) : (
            <List head={["Model server", "Address", "Added by", "Published models"]} minWidth={640}>
              {all.map((server) => (
                <Table.Tr key={server.id}>
                  <Table.Td>
                    <Anchor component={Link} to={`/shared-models/${server.id}`} style={{ overflowWrap: "anywhere" }}>
                      {server.name}
                    </Anchor>
                  </Table.Td>
                  <Table.Td style={{ overflowWrap: "anywhere" }}>
                    {withoutSlash(server.address)}
                    {server.hostName && (
                      <Text size="sm" c="dimmed">
                        From {server.hostName}
                      </Text>
                    )}
                  </Table.Td>
                  <Table.Td>{server.owner ?? "Someone who was removed"}</Table.Td>
                  <Table.Td>
                    {server.models
                      .filter(({ published }) => published)
                      .map(({ name }) => name)
                      .join(", ") || "None"}
                  </Table.Td>
                </Table.Tr>
              ))}
            </List>
          )
        }
      </Loaded>
    </Page>
  )
}

function ServerForm({ server, added }: { server?: ModelServer; added?: (id: string) => void }) {
  const [name, setName] = useState(server?.name ?? "")
  const [address, setAddress] = useState(server?.hostId ? "" : (server?.address ?? ""))
  const [from, setFrom] = useState(server?.hostId ?? SWARM_SERVER)
  const [listed, setListed] = useState<string | null>(server?.hostId ? server.address : null)
  const hosts = useApi<ModelHost[]>("/model-hosts")
  // The saved one stays, even if the host doesn't reach it any more.
  const saved = server?.hostId ? [{ id: server.hostId, name: server.hostName ?? "", addresses: [server.address] }] : []
  const offered = [...(hosts.data ?? []), ...saved.filter(({ id }) => !hosts.data?.some((one) => one.id === id))]
  const host = offered.find(({ id }) => id === from)
  const addresses = [...new Set([...saved, ...offered].filter(({ id }) => id === from).flatMap(({ addresses }) => addresses))]
  const listedThere = listed && addresses.includes(listed) ? listed : null
  const chosen = host ? (listedThere ?? "") : address.trim()
  const staysThere = host && /^http:\/\/(localhost|127\.|\[::1\])/.test(chosen)
  const [key, setKey] = useState("")
  const [noKey, setNoKey] = useState(false)
  const [mostRequests, setMostRequests] = useState<number | string>(server?.mostRequests ?? 1)
  const keeps = server?.hasKey && !key && !noKey
  return (
    <Form
      button={server ? "Save" : "Add model server"}
      save={async () => {
        const entered = { name, address: chosen, hostId: host?.id ?? null, mostRequests: Number(mostRequests), ...(keeps ? {} : { key: noKey ? "" : key }) }
        if (server) return request("PATCH", `/model-servers/${server.id}`, entered)
        added?.((await request<{ id: string }>("POST", "/model-servers", entered)).id)
      }}
    >
      <TextInput
        label="Name"
        description="Only you and administrators see it."
        value={name}
        onChange={(event) => setName(event.currentTarget.value)}
        required
        maxLength={60}
        autoComplete="off"
        data-autofocus
      />
      {offered.length > 0 && (
        <Radio.Group
          label="Reached from"
          description="For an address in your network, choose the swarm server. That also works while your hosts are offline. Choose a host if only it reaches the model server, such as one that only listens on that computer. That's also right if the swarm server runs on the same computer."
          value={from}
          onChange={setFrom}
        >
          <Stack gap="xs" mt="xs">
            <Radio value={SWARM_SERVER} label="The swarm server" />
            {offered.map(({ id, name }) => (
              <Radio key={id} value={id} label={name} />
            ))}
          </Stack>
        </Radio.Group>
      )}
      {host ? (
        <Select
          label="Address"
          description={`What ${host.name} reaches. An administrator can add others on its page.`}
          data={addresses.map((one) => ({ value: one, label: withoutSlash(one) }))}
          value={listedThere}
          onChange={setListed}
          allowDeselect={false}
          required
        />
      ) : (
        <TextInput
          label="Address"
          description={`As the swarm server reaches it, with its port.${
            offered.length === 0
              ? " If it only listens on one of your hosts, an administrator has to add its address on that host's page first."
              : ""
          }`}
          placeholder="http://192.168.1.20:11434"
          value={address}
          onChange={(event) => setAddress(event.currentTarget.value)}
          required
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
        />
      )}
      {chosen.startsWith("http://") && !staysThere && (
        <Text size="sm">Without https, everyone's prompts and the key travel unencrypted through your network.</Text>
      )}
      {chosen.startsWith("https://") && (
        <Text size="sm">This is for model servers of your own. Don't share your personal key of an AI service with others here.</Text>
      )}
      <PasswordInput
        label="Key"
        description={
          server?.hasKey
            ? "One is saved. Leave this empty to keep it."
            : "Only if the model server needs one. It is encrypted and never shown again."
        }
        value={key}
        onChange={(event) => setKey(event.currentTarget.value)}
        disabled={noKey}
        // Password managers would offer to save it, or fill in the wrong one.
        autoComplete="off"
        data-1p-ignore
        data-lpignore="true"
      />
      {server?.hasKey && (
        <Switch label="It needs no key any more" checked={noKey} onChange={(event) => setNoKey(event.currentTarget.checked)} />
      )}
      <NumberInput
        label="Requests at once"
        description="How many it handles at the same time. Others wait for their turn. Ollama handles one unless you set OLLAMA_NUM_PARALLEL."
        value={mostRequests}
        onChange={setMostRequests}
        min={1}
        max={1000}
        allowDecimal={false}
        required
      />
    </Form>
  )
}

export function ModelServerPage() {
  const server = useApi<ModelServer>(`/model-servers/${useParams().id}`)
  return <Loaded query={server}>{(server) => <ModelServerDetails server={server} />}</Loaded>
}

type Found = FoundModels["models"][number]

function ModelServerDetails({ server }: { server: ModelServer }) {
  const path = `/model-servers/${server.id}`
  const navigate = useNavigate()
  // Only when someone looks, because it asks the model server.
  const found = useApi<FoundModels>(`${path}/found`, 3600)
  const remove = useChange(() => request("DELETE", path), { done: () => navigate("/shared-models") })
  const protocol = found.data?.protocol ?? "chat-completions"
  const listed = found.error ? [] : (found.data?.models ?? [])
  const others = listed.filter(({ model }) => !server.models.some((one) => one.model === model))
  const publish = (one?: Found) =>
    openForm(one ? `Publish ${one.model}` : "Publish a model", <ModelForm server={server} found={one} protocol={protocol} />)
  return (
    <Page title={server.name} up={[{ to: "/shared-models", label: "Shared models" }]}>
      <Facts
        facts={[
          ["Address", withoutSlash(server.address)],
          ["Reached from", server.hostName ?? "The swarm server"],
          ["Key", server.hasKey ? "Saved" : "None"],
          ["Requests at once", server.mostRequests],
          ["Added", <><When at={server.createdAt} /> by {server.owner ?? "someone who was removed"}</>],
        ]}
      />
      <Section
        title="Models"
        about="Nobody else sees a model before you publish it. That also goes for new ones on this server."
        action={
          <Group gap="xs">
            <Button size="xs" variant="default" loading={found.isFetching} onClick={() => found.refetch()}>
              Look again
            </Button>
            <Button size="xs" variant="default" onClick={() => publish()}>
              Enter by hand
            </Button>
          </Group>
        }
      >
        {found.error && (
          <Alert color="yellow" role="alert" mb="sm">
            {found.error.message}
          </Alert>
        )}
        {server.models.length + others.length === 0 ? (
          <Empty>{found.isPending ? "Asking the model server." : "No models yet."}</Empty>
        ) : (
          <List head={["Model", "Context", "Who can use it", "Status", ""]} minWidth={640}>
            {server.models.map((model) => (
              <Table.Tr key={model.id}>
                <Table.Td style={{ overflowWrap: "anywhere" }}>
                  <Anchor component={Link} to={`/shared-models/${server.id}/models/${model.id}`}>
                    {model.name}
                  </Anchor>
                </Table.Td>
                <Table.Td>{tokens(model.context)}</Table.Td>
                <Table.Td>{model.access.map(({ name }) => name).join(", ") || "Nobody yet"}</Table.Td>
                <Table.Td>
                  <Published model={model} />
                </Table.Td>
                <Table.Td />
              </Table.Tr>
            ))}
            {others.map((one) => (
              <Table.Tr key={one.model}>
                <Table.Td style={{ overflowWrap: "anywhere" }}>
                  {one.model}
                  {one.runsAt && (
                    <Text size="sm" c="dimmed">
                      Really runs at {one.runsAt}
                    </Text>
                  )}
                </Table.Td>
                <Table.Td>{one.context ? tokens(one.context) : one.mostContext ? `Up to ${tokens(one.mostContext)}` : "Unknown"}</Table.Td>
                <Table.Td />
                <Table.Td />
                <Table.Td ta="right">
                  <Button size="xs" variant="default" aria-label={`Publish ${one.model}`} onClick={() => publish(one)}>
                    Publish
                  </Button>
                </Table.Td>
              </Table.Tr>
            ))}
          </List>
        )}
      </Section>
      <Section title="Settings">
        <Setting title="Connection" about="Its name, address and key, and how many requests it handles at once.">
          <Button size="xs" variant="default" onClick={() => openForm(`Change ${server.name}`, <ServerForm server={server} />)}>
            Change
          </Button>
        </Setting>
        <Divider />
        <Setting title="Remove" about="Nobody can use its models any more. The model server itself isn't changed.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${server.name}?`,
                text: "Nobody can use its models any more, and you would have to choose again who may. The model server itself isn't changed.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}

/** For a new model, or one that is in the list already. */
function ModelForm(props: { server: ModelServer; found?: Found; protocol: Protocol; saved?: SharedModel }) {
  const { server, found, saved } = props
  const [model, setModel] = useState(found?.model ?? "")
  const [name, setName] = useState(saved?.name ?? found?.model.slice(0, 60) ?? "")
  const [protocol, setProtocol] = useState(saved?.protocol ?? props.protocol)
  const [context, setContext] = useState<number | string>(saved?.context ?? found?.context ?? "")
  const [longest, setLongest] = useState<number | string>(saved?.longestAnswer ?? "")
  const [tools, setTools] = useState(saved?.tools ?? found?.tools ?? false)
  const [pictures, setPictures] = useState(saved?.pictures ?? found?.pictures ?? false)
  const [mostRequests, setMostRequests] = useState<number | string>(saved?.mostRequests ?? "")
  const [who, setWho] = useState("me")
  // Leaves most of it for what the model reads.
  const usual = Math.max(1, Math.min(32_000, Math.floor(Number(context) / 4)))
  const path = `/model-servers/${server.id}/models`
  // Still there from the server's page, or asked for now. Unknown while the server is away.
  const listed = useApi<FoundModels>(`/model-servers/${server.id}/found`, 3600)
  const isOllama = (listed.data?.protocol ?? props.protocol) === "ollama"
  return (
    <Form
      button={saved ? "Save" : "Publish"}
      save={() =>
        request(saved ? "PATCH" : "POST", saved ? `${path}/${saved.id}` : path, {
          model,
          name,
          protocol,
          context: Number(context),
          longestAnswer: longest === "" ? usual : Number(longest),
          tools,
          pictures,
          mostRequests: mostRequests === "" ? null : Number(mostRequests),
          everyone: who === "everyone",
        })
      }
    >
      {found?.runsAt && (
        <Alert color="yellow" title="This model isn't local">
          Ollama sends its prompts to {found.runsAt}. Everything that people and their agents read with it leaves your network.
        </Alert>
      )}
      {!saved && !found && (
        <TextInput
          label="Model"
          description="Exactly as the model server calls it."
          value={model}
          onChange={(event) => setModel(event.currentTarget.value)}
          required
          maxLength={200}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          data-autofocus
        />
      )}
      <TextInput
        label="Name"
        description="What people see in OpenCode."
        value={name}
        onChange={(event) => setName(event.currentTarget.value)}
        required
        maxLength={60}
        autoComplete="off"
      />
      <Select
        label="Protocol"
        description="What the model server speaks. Nothing is translated."
        data={PROTOCOLS}
        value={protocol}
        onChange={(value) => value && setProtocol(value as Protocol)}
        allowDeselect={false}
      />
      {isOllama && (protocol === "chat-completions" || protocol === "messages") && (
        <Text size="sm" role="status">
          Ollama cuts off long prompts here without saying so, and an agent would forget its task. Its own API is better for OpenCode.
        </Text>
      )}
      <NumberInput
        label="Context"
        description={`In tokens, for one request.${
          found?.mostContext ? ` This model can have ${found.mostContext.toLocaleString()} at most, but more needs more memory.` : ""
        }`}
        value={context}
        onChange={setContext}
        min={1}
        allowDecimal={false}
        thousandSeparator
        required
      />
      {isOllama && (
        <Text size="sm">
          Set OLLAMA_CONTEXT_LENGTH to at least this number where Ollama runs. The same number is best, because otherwise it may load
          the model again each time another program uses it.
        </Text>
      )}
      {Number(context) > 0 && Number(context) < ENOUGH_FOR_CODING && (
        <Text size="sm" role="status">
          That is little for coding. Agents work better with {tokens(ENOUGH_FOR_CODING)} or more.
        </Text>
      )}
      <NumberInput
        label="Longest answer"
        description="In tokens. It takes its part of the context."
        placeholder={context ? usual.toLocaleString() : undefined}
        value={longest}
        onChange={setLongest}
        min={1}
        allowDecimal={false}
        thousandSeparator
      />
      <Switch
        label="It can use tools"
        description={found && found.tools === null ? "The model server doesn't say. Agents can't work without tools." : "Agents can't work without tools."}
        checked={tools}
        onChange={(event) => setTools(event.currentTarget.checked)}
      />
      <Switch
        label="It understands pictures"
        description={found && found.pictures === null ? "The model server doesn't say." : undefined}
        checked={pictures}
        onChange={(event) => setPictures(event.currentTarget.checked)}
      />
      <NumberInput
        label="Requests at once"
        description={`Leave this empty for as many as the server handles, which is ${server.mostRequests}.`}
        value={mostRequests}
        onChange={setMostRequests}
        min={1}
        max={1000}
        allowDecimal={false}
      />
      {!saved && (
        <Radio.Group label="Who can use it" value={who} onChange={setWho}>
          <Stack gap="xs" mt="xs">
            <Radio value="me" label="Only you for now" description="You can add people and groups afterward." />
            <Radio value="everyone" label="Everyone" description="Also people who join later." />
          </Stack>
        </Radio.Group>
      )}
    </Form>
  )
}

export function SharedModelPage() {
  const { server: id, id: model } = useParams()
  const server = useApi<ModelServer>(`/model-servers/${id}`)
  return (
    <Loaded query={server}>
      {(server) => {
        const found = server.models.find((one) => one.id === model)
        return found ? <SharedModelDetails server={server} model={found} /> : <Gone server={server} />
      }}
    </Loaded>
  )
}

const Gone = ({ server }: { server: ModelServer }) => (
  <Page title="This model was removed" up={[{ to: `/shared-models/${server.id}`, label: server.name }]}>
    <Empty>Nobody can use it any more.</Empty>
  </Page>
)

function PersonLimitsList({ path, limits, people }: { path: string; limits: PersonLimits[]; people: Grant[] }) {
  const remove = useChange((holder: string) => request("DELETE", `${path}/limits/${holder}`))
  const others = people.filter(({ holder }) => !limits.some((one) => one.holder === holder))
  return (
    <Section
      title="Limits for people"
      about="People take turns at a busy model without this. A limit also holds someone back while there are free places."
      action={
        <Button size="xs" variant="default" onClick={() => openForm("Limit someone", <PersonLimitsForm path={path} people={others} />)}>
          Add limit
        </Button>
      }
    >
      {limits.length === 0 ? (
        <Empty>Nobody has a limit.</Empty>
      ) : (
        <List head={["Name", "At once", "Per minute", ""]}>
          {limits.map((one) => (
            <Table.Tr key={one.holder}>
              <Table.Td>{one.name}</Table.Td>
              <Table.Td>{one.atOnce ?? "No limit"}</Table.Td>
              <Table.Td>{one.perMinute ?? "No limit"}</Table.Td>
              <Table.Td>
                <Group justify="flex-end" gap="xs">
                  <Button
                    size="xs"
                    variant="default"
                    aria-label={`Change the limit of ${one.name}`}
                    onClick={() => openForm(`Limit ${one.name}`, <PersonLimitsForm path={path} saved={one} />)}
                  >
                    Change
                  </Button>
                  <Button
                    size="xs"
                    variant="default"
                    aria-label={`Remove the limit of ${one.name}`}
                    onClick={() => remove.mutate(one.holder)}
                  >
                    Remove
                  </Button>
                </Group>
              </Table.Td>
            </Table.Tr>
          ))}
        </List>
      )}
    </Section>
  )
}

/** For someone who has none yet, or whose limits are there already. */
function PersonLimitsForm({ path, people, saved }: { path: string; people?: Grant[]; saved?: PersonLimits }) {
  const [holder, setHolder] = useState<string | null>(saved?.holder ?? null)
  const [atOnce, setAtOnce] = useState<number | string>(saved?.atOnce ?? "")
  const [perMinute, setPerMinute] = useState<number | string>(saved?.perMinute ?? "")
  const number = (entered: number | string) => (entered === "" ? null : Number(entered))
  return (
    <Form
      button="Save"
      entered={`${holder} ${atOnce} ${perMinute}`}
      save={() => request("PUT", `${path}/limits/${holder}`, { atOnce: number(atOnce), perMinute: number(perMinute) })}
    >
      {people && (
        <Select
          label="Person"
          data={people.map(({ holder, name }) => ({ value: holder, label: name }))}
          value={holder}
          onChange={setHolder}
          searchable
          nothingFoundMessage="Nobody else to add"
          required
        />
      )}
      <NumberInput
        label="Requests at once"
        description="Leave this empty for no limit."
        value={atOnce}
        onChange={setAtOnce}
        min={1}
        max={1000}
        allowDecimal={false}
      />
      <NumberInput
        label="Requests per minute"
        description="Leave this empty for no limit. An agent asks again after each step, so it often needs several a minute."
        value={perMinute}
        onChange={setPerMinute}
        min={1}
        max={1000}
        allowDecimal={false}
      />
    </Form>
  )
}

function SharedModelDetails({ server, model }: { server: ModelServer; model: SharedModel }) {
  const path = `/model-servers/${server.id}/models/${model.id}`
  const navigate = useNavigate()
  const audiences = useApi<Grant[]>("/model-audiences")
  const setPublished = useChange((published: boolean) => request(published ? "PUT" : "DELETE", `${path}/published`))
  const setForBots = useChange((may: boolean) => request(may ? "PUT" : "DELETE", `${path}/for-bots`))
  const remove = useChange(() => request("DELETE", path), { done: () => navigate(`/shared-models/${server.id}`) })
  return (
    <Page
      title={model.name}
      up={[
        { to: "/shared-models", label: "Shared models" },
        { to: `/shared-models/${server.id}`, label: server.name },
      ]}
    >
      <Facts
        facts={[
          ["Status", <Published model={model} />],
          ["On the server", model.model],
          ["Protocol", protocolLabel(model.protocol)],
          ["Context", tokens(model.context)],
          ["Longest answer", tokens(model.longestAnswer)],
          ["Tools", model.tools ? "Yes" : "No, so agents can't work with it"],
          ["Pictures", model.pictures ? "Yes" : "No"],
          ["Requests at once", model.mostRequests ?? `As many as the server handles, which is ${server.mostRequests}`],
        ]}
      />
      <WhoCanUse
        path={path}
        about="Neither administrators nor you can use it without being in this list."
        access={model.access}
        choices={[EVERYONE, ...(audiences.data ?? [])]}
      >
        <Switch
          mt="md"
          label="Also for bots of these people"
          description="Then everyone who may give work to such a bot uses this model through it, such as a whole channel in Slack or Discord. Your own bots don't need this."
          checked={model.forBots}
          disabled={setForBots.isPending}
          onChange={(event) => setForBots.mutate(event.currentTarget.checked)}
        />
      </WhoCanUse>
      <PersonLimitsList path={path} limits={model.limits} people={(audiences.data ?? []).filter(({ holder }) => holder.startsWith("person-"))} />
      <Section title="Settings">
        <Setting title="Model" about="Its name, protocol and context, and what it can do.">
          <Button
            size="xs"
            variant="default"
            onClick={() => openForm(`Change ${model.name}`, <ModelForm server={server} saved={model} protocol={model.protocol} />)}
          >
            Change
          </Button>
        </Setting>
        <Divider />
        <Setting
          title={model.published ? "Hide" : "Publish"}
          about={
            model.published
              ? "Nobody can use it until you publish it again. Its settings and who can use it stay."
              : "Those who can use it see it again."
          }
        >
          <Button size="xs" variant="default" loading={setPublished.isPending} onClick={() => setPublished.mutate(!model.published)}>
            {model.published ? "Hide" : "Publish"}
          </Button>
        </Setting>
        <Divider />
        <Setting title="Remove" about="Nobody can use it any more. It stays on the model server.">
          <Button
            size="xs"
            color="red"
            variant="light"
            onClick={() =>
              confirm({
                title: `Remove ${model.name}?`,
                text: "Nobody can use it any more, and you would have to choose again who may. It stays on the model server.",
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </Page>
  )
}
