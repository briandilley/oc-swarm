import {
  Alert,
  Anchor,
  Autocomplete,
  Badge,
  Box,
  Button,
  Checkbox,
  Group,
  Loader,
  Paper,
  Radio,
  Select,
  Stack,
  Table,
  Text,
  Textarea,
  TextInput,
} from "@mantine/core"
import { useDebouncedValue } from "@mantine/hooks"
import { useQueries, useQuery, type UseQueryResult } from "@tanstack/react-query"
import { type KeyboardEvent, type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react"
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router"

import {
  type AgentModels,
  type AiConnection,
  CHATGPT_PLANS,
  type ChatgptPlan,
  CLAUDE_PLANS,
  type ClaudePlan,
  client,
  type GitChoices,
  type GitConnection,
  type GitReach,
  type Machine,
  type Model,
  type OpenSession,
  request,
  type Session,
  useApi,
  useChange,
} from "../api"
import { whoReads } from "../../../plugin/src/bots"
import { inLineAt, isTold, missed, type PromptFile, wordsOf } from "../../../plugin/src/conversation"
import { inLine, worked } from "../../../plugin/src/text"
import { inWords, tokensOf } from "../../../plugin/src/used"
import { type Question, useConversation } from "../conversation"
import { filesPage } from "../files"
import { describeNetwork, DIRECTLY } from "../network"
import { confirm, Empty, List, Loaded, Page, Section, When } from "../parts"
import { usePromptFiles } from "../prompt-files"
import { ASKS, LET_IT, type Warning } from "../../../plugin/src/without-asking"
import { askOnce, HowToWork } from "../without-asking"
import { WasTold } from "./agent-text"
import { BotSessions } from "./bot-sessions"
import { usable as usableAccounts } from "./git"
import { AddFiles, FileList, pasteFiles } from "./prompt-files"
import { ChangesButton } from "./session-changes"
import { ItemView, Prompt } from "./session-items"
import { BesidePreview, PreviewButton, usePreview } from "./session-preview"
import { PlansWaiting } from "./plans"
import { InTheWay } from "./sandboxes"
import { QuestionCard } from "./session-questions"
import { terminalsPath } from "./terminals"

const LONGEST_PROMPT = 100_000
/** What a thread can show. */
const LONGEST_IN_THREAD = 10_000

const titleOf = ({ title }: Session) => title || "New session"

const STATES: Record<Session["state"], { label: string; color: string }> = {
  starting: { label: "Starting", color: "blue" },
  cloning: { label: "Cloning", color: "blue" },
  notCloned: { label: "Not cloned", color: "red" },
  working: { label: "Working", color: "blue" },
  asking: { label: "Needs your answer", color: "yellow" },
  idle: { label: "Ready", color: "green" },
}

/** Shows it in lists too, because its owner may have forgotten which ones do. */
function WithoutAsking({ session }: { session: Session }) {
  return (
    session.withoutAsking &&
    !session.endedBecause && (
      <Badge variant="outline" color="yellow">
        Works without asking
      </Badge>
    )
  )
}

/** Shows it in lists too, because nobody may look at that session. */
function Worked({ session }: { session: Session }) {
  return (
    session.workedHours && (
      <Badge variant="outline" color="blue">
        Has {worked(session.workedHours)}
      </Badge>
    )
  )
}

export function SessionState({ session }: { session: Session }) {
  if (session.endedBecause)
    return (
      <Badge variant="light" color="gray">
        Ended
      </Badge>
    )
  if (session.offline)
    return (
      <Badge variant="light" color="gray">
        Offline
      </Badge>
    )
  if (session.problem && session.state !== "notCloned")
    return (
      <Badge variant="light" color="yellow">
        Waiting
      </Badge>
    )
  const sleeps = session.sandboxState === "falling-asleep" || session.sandboxState === "asleep"
  const { label, color } =
    sleeps && session.state === "idle"
      ? { label: "Asleep", color: "gray" }
      : session.stopping
        ? { label: "Stopping", color: "gray" }
        : (session.stoppedBecause || session.stoppedNote) && session.state === "idle"
          ? { label: "Stopped", color: "gray" }
          : STATES[session.state]
  const moves = (session.stopping && !sleeps) || ["starting", "cloning", "working"].includes(session.state)
  return (
    <Badge variant="light" color={color} leftSection={moves && <Loader size={10} color={color} />}>
      {label}
    </Badge>
  )
}

/** What is good to know about a session, and no problem. */
export function SessionNote({ session }: { session: Session }) {
  const notes = [session.stoppedNote, session.sandboxNote, session.endedPrograms].filter(Boolean)
  if (notes.length === 0 || session.stoppedBecause) return null
  return (
    <Text size="sm" c="dimmed" role="note" style={{ overflowWrap: "anywhere" }}>
      {notes.join(" ")}
    </Text>
  )
}

export function Sessions() {
  const sessions = useApi<Session[]>("/sessions")
  const missing = useApi<string[]>("/sessions/missing")
  return (
    <Page
      title="Sessions"
      about="Your conversations with agents. Nobody else can see them in these pages."
      action={
        <Group gap="xs">
          <Button size="xs" variant="default" component={Link} to="/plans">
            Plans for agents
          </Button>
          <Button size="xs" component={Link} to="/sessions/new">
            Start session
          </Button>
        </Group>
      }
    >
      <PlansWaiting />
      {missing.data && missing.data.length > 0 && (
        <Alert role="region" color="yellow" title="Some sessions may be missing" mb="md">
          The server was restored from a backup. Sessions from after it come back from these machines:
          {missing.data.map((why) => (
            <Text key={why} size="sm" mt="xs" style={{ overflowWrap: "anywhere" }}>
              {why}
            </Text>
          ))}
        </Alert>
      )}
      <Loaded query={sessions}>
        {(all) =>
          all.length === 0 ? (
            <Empty>No sessions yet. Start one to have an agent work for you on a machine.</Empty>
          ) : (
            <List head={["Session", "Status", "Machine", "Last active"]} minWidth={600}>
              {all.map((session) => (
                <Table.Tr key={session.id}>
                  <Table.Td style={{ overflowWrap: "anywhere" }}>
                    <Anchor component={Link} to={`/sessions/${session.id}`}>
                      {titleOf(session)}
                    </Anchor>
                    <Text size="xs" c="dimmed">
                      {session.modelName}
                    </Text>
                  </Table.Td>
                  <Table.Td>
                    <Stack gap={4} align="flex-start">
                      <SessionState session={session} />
                      <WithoutAsking session={session} />
                      <Worked session={session} />
                    </Stack>
                  </Table.Td>
                  <Table.Td>{session.machineName}</Table.Td>
                  <Table.Td>
                    <When at={session.activeAt} />
                  </Table.Td>
                </Table.Tr>
              ))}
            </List>
          )
        }
      </Loaded>
      <OfBots />
    </Page>
  )
}

/** Below their own, for people who have bots. */
function OfBots() {
  const { data } = useApi<{ hasBots: boolean }>("/bots/sessions")
  return (
    data?.hasBots && (
      <Section title="Sessions of your bots" about="Others read along there, in the thread that each belongs to.">
        <BotSessions />
      </Section>
    )
  )
}

export function NewSession() {
  const machines = useApi<Machine[]>("/machines")
  const connections = useApi<AiConnection[]>("/ai-connections", 30)
  const plans = usePlans()
  const sessions = useApi<Session[]>("/sessions", 30)
  return (
    <Page title="Start a session" about="The agent works in a sandbox on the machine until it is done.">
      <Loaded query={machines}>
        {(machines) => (
          <Loaded query={connections}>
            {(connections) => (
              <Loaded query={plans}>
                {(plans) => (
                  <Loaded query={sessions}>
                    {(earlier) => (
                      <StartForm machines={machines} connections={connections} plans={plans} earlier={earlier} />
                    )}
                  </Loaded>
                )}
              </Loaded>
            )}
          </Loaded>
        )}
      </Loaded>
    </Page>
  )
}

/** One of the person's Claude plans or ChatGPT accounts, on one computer. Or the shared models that they
 * may use, which only some hosts can. */
type Plan = Pick<ClaudePlan, "id" | "usable" | "problem" | "name"> & {
  machines: { id: string }[]
  shared?: boolean
  limitedUntil?: string | null
}

/** All of the person's plans, and shared models. */
function usePlans() {
  const claude = useApi<ClaudePlan[]>(CLAUDE_PLANS, 30)
  const chatgpt = useApi<ChatgptPlan[]>(CHATGPT_PLANS, 30)
  const shared = useApi<AgentModels | null>("/agent-models", 30)
  if (!claude.data) return claude as UseQueryResult<Plan[], Error>
  if (!chatgpt.data) return chatgpt as UseQueryResult<Plan[], Error>
  if (shared.data === undefined) return shared as unknown as UseQueryResult<Plan[], Error>
  // Most problems already name their plan.
  const withName = ({ name, problem }: Plan) => (!problem || problem.includes(name) ? problem : `${name}: ${problem}`)
  const named = claude.data.map((plan) => ({ ...plan, problem: withName(plan) }))
  const { id = "", machines = [], outdated = [] } = shared.data ?? {}
  const models = { id, name: "Shared local models", shared: true }
  const works = { ...models, machines: machines.map((id) => ({ id })), usable: true, problem: null }
  const needUpdate = outdated.map(({ machine, why }) => ({ ...models, machines: [{ id: machine }], usable: false, problem: why }))
  return { ...chatgpt, data: [...named, ...chatgpt.data, ...(shared.data ? [works, ...needUpdate] : [])] } as UseQueryResult<Plan[], Error>
}

/** What a session on a machine can use. A plan only works where the person is signed in. */
const choicesOn = (machine: string | null | undefined, connections: AiConnection[], plans: Plan[]): Connection[] => {
  const here = plans.filter(({ usable, machines }) => usable && machines.some(({ id }) => id === machine))
  return [...here.filter(({ shared }) => !shared), ...connections, ...here.filter(({ shared }) => shared)]
}

/** Why some on a machine are missing, or won't answer yet. */
const problemsOn = (machine: string | null | undefined, plans: Plan[]) =>
  plans
    .filter(({ machines, problem }) => problem && machines.some(({ id }) => id === machine))
    .map(({ problem }) => problem)
    .join(" ")

type Connection = { id: string; name: string; shared?: boolean }

/** From a session that couldn't start, to change something and try another one. */
type Again = {
  machine: string | null
  /** Its sandbox, if it shared that with other sessions. */
  sandbox: string | null
  connection: string | null
  model: string
  repository: string
  branch: string
  text: string
  /** Names of files that the server doesn't have any more. */
  files: string[]
}

const OFF_HERE = "An administrator turned this off for this machine. Your default doesn't count here."
/** Stands for a sandbox that doesn't exist yet. */
const NEW = "new"

/** Starts with what the person chose last time. */
function StartForm(props: {
  machines: Machine[]
  connections: AiConnection[]
  plans: Plan[]
  earlier: Session[]
}) {
  const { machines, plans, earlier } = props
  const navigate = useNavigate()
  const [asked] = useSearchParams()
  const again = useLocation().state as Again | null
  const [chosenMachine, setMachine] = useState(again?.machine ?? asked.get("machine"))
  const [chosenPlace, setPlace] = useState(again && (again.sandbox ?? NEW))
  const [chosenConnection, setConnection] = useState(again?.connection ?? null)
  const [chosenModel, setModel] = useState(again?.model)
  const [repository, setRepository] = useState(again?.repository ?? "")
  const [branch, setBranch] = useState(again?.branch ?? "")
  const [text, setText] = useState(again?.text ?? "")
  const [withGit, setWithGit] = useState(false)
  const [chosenHow, setHow] = useState<"ask" | "without">()
  const [chosenAccount, setAccount] = useState<string | null>(null)
  // The usual one comes first.
  const accounts = usableAccounts(useApi<GitConnection[]>("/git-connections", 30).data)
  const reached = useQueries({
    queries: accounts
      .filter(({ signedIn }) => signedIn)
      .map(({ id }) => ({ queryKey: [`/git-connections/${id}/repositories`], refetchInterval: 60_000 })),
    combine: (all) => all.flatMap(({ data }) => (data as GitReach | undefined)?.repositories.map(({ address }) => address) ?? []),
  })
  const suggested = [...new Set(reached)]
  const files = usePromptFiles()

  /** Where a session can work on a machine: in one that its owner keeps, or in a new one. */
  const placesOn = ({ personal, direct, unavailable, full, noAgents }: Machine) =>
    [...personal, { id: NEW, name: "A new sandbox", direct, unavailable, full }].map(({ unavailable, ...place }) => ({ ...place, whyNot: unavailable ?? noAgents }))
  /** Nothing if there is a place. */
  const whyNot = (machine: Machine) => {
    const reasons = placesOn(machine).map(({ whyNot }) => whyNot)
    return reasons.includes(null) ? null : reasons[0]
  }
  const usable = machines.filter((machine) => !whyNot(machine))
  const pick = <T extends { id: string }>(from: T[], ...wanted: (string | null | undefined)[]) =>
    wanted.map((id) => from.find((one) => one.id === id)).find(Boolean) ?? from[0]
  const chosen = pick(usable, chosenMachine, earlier[0]?.machineId)
  const machine = chosen?.id
  const places = chosen ? placesOn(chosen) : []
  const possible = places.filter(({ whyNot }) => !whyNot)
  // Nobody who wants a new one may end up next to their other sessions.
  const chosenOne = pick(chosenPlace === NEW ? possible.filter(({ id }) => id === NEW) : possible, chosenPlace)
  const place = chosenOne?.id
  const full = chosenOne?.full
  const connections = choicesOn(machine, props.connections, plans)
  const connection = pick(connections, chosenConnection, earlier[0]?.aiConnectionId)?.id
  const model = chosenModel ?? lastModel(earlier, connection)
  const usual = chosen?.startsWithoutAsking ? "without" : "ask"
  const how = chosen?.mayWorkWithoutAsking ? (chosenHow ?? usual) : "ask"

  const gives = place === NEW && withGit && accounts.length > 0
  const [typed] = useDebouncedValue(repository.trim(), 400)
  const where = new URLSearchParams({ repository: typed, ...(place && place !== NEW && { sandbox: place }) })
  const fitting = useApi<GitChoices>(accounts.length > 1 && typed ? `/git-connections/for?${where}` : undefined, 60).data
  const unclear = fitting && !fitting.chosen && fitting.accounts.length > 1
  // Several fit the repository equally well, or nothing says which one the new sandbox should have.
  const asksFor = unclear ? fitting.accounts : gives && accounts.length > 1 && !fitting?.chosen ? accounts : []
  const account = asksFor.length > 0 ? asksFor.find(({ id }) => id === chosenAccount)?.id : (fitting?.chosen ?? accounts[0]?.id)

  const start = useChange(
    (files: string[]) =>
      askOnce(LET_IT, (read) => request<{ id: string } | { unread: Warning[] }>("POST", "/sessions", {
        machineId: machine,
        sandboxId: place === NEW ? null : place,
        gitConnectionId: gives ? account : null,
        gitAccountId: asksFor.length > 0 ? account : null,
        aiConnectionId: connection,
        model,
        repository,
        branch,
        text,
        files,
        // Without this, the server does what the person wants for all new ones, or asks first if that changed.
        ...((chosenHow || how === "ask") && { withoutAsking: how === "without", read }),
      })),
    { quiet: true, done: (started) => started && navigate(`/sessions/${started.id}`) },
  )
  const ready = Boolean(machine && place && connection && model.trim() && text.trim() && files.ready && (asksFor.length === 0 || account))
  const send = () => {
    const chosen = ready && !start.isPending && files.take()
    if (chosen) start.mutate(chosen)
  }

  if (props.connections.length === 0 && plans.length === 0)
    return (
      <Missing to="/ai" action="Add an AI connection">
        Agents need an AI service to work with. Connect one with your own API key first.
      </Missing>
    )
  if (usable.length === 0)
    return (
      <Missing to="/" action="Go to your machines">
        {machines.length === 0
          ? "You don't have access to any machines yet. Ask an administrator to add you to one."
          : "None of your machines can take a new session right now."}
        {machines.map((machine) => (
          <Text key={machine.id} span display="block" size="sm" c="dimmed" mt="xs">
            {machine.name}: {whyNot(machine)}
          </Text>
        ))}
      </Missing>
    )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        send()
      }}
    >
      <Stack maw={640}>
        {start.error && (
          <Alert color="red" role="alert">
            {start.error.message}
          </Alert>
        )}
        <Select
          label="Machine"
          data={machines.map((one) => ({ value: one.id, label: one.name, disabled: Boolean(whyNot(one)) }))}
          value={machine}
          onChange={setMachine}
          description={chosen && [chosenOne?.direct && `${DIRECTLY}, which keeps less apart.`, describeNetwork(chosen)].filter(Boolean).join(" ")}
          inputWrapperOrder={["label", "input", "description", "error"]}
          allowDeselect={false}
        />
        <Radio.Group label="Sandbox" value={place ?? null} onChange={setPlace}>
          <Stack gap="xs" mt={4}>
            {chosen?.personal.length === 0 && (
              <Radio
                disabled
                value=""
                label="Your sandbox"
                description={
                  <>
                    <Anchor component={Link} to={`/set-up?machine=${chosen.id}`} size="xs">
                      Set up this machine
                    </Anchor>{" "}
                    once to have one that stays.
                  </>
                }
              />
            )}
            {places.map(({ id, name, direct, whyNot }) => (
              <Radio
                key={id}
                value={id}
                disabled={Boolean(whyNot)}
                // With more than one, only their names tell them apart.
                label={id === NEW || places.length > 2 ? name : "Your sandbox"}
                description={
                  whyNot ??
                  (id === NEW
                    ? direct
                      ? "Only for this session."
                      : "Only for this session. Choose this for code you don't trust."
                    : "Keeps your tools and sign-ins. The session gets its own folder, but its code can still reach the files and sign-ins of your other sessions there.")
                }
              />
            ))}
          </Stack>
        </Radio.Group>
        <Radio.Group label="Commands" value={how} onChange={(value) => setHow(value as "ask" | "without")}>
          <Stack gap="xs" mt={4}>
            <Radio value="ask" label="Ask first" description={ASKS} />
            <Radio
              value="without"
              label="Work without asking"
              description={chosen?.mayWorkWithoutAsking ? chosen.withoutAskingMeans : OFF_HERE}
              disabled={!chosen?.mayWorkWithoutAsking}
            />
            {chosen?.asksBecause && chosen.mayWorkWithoutAsking && how === "ask" && !chosenHow && (
              <Text size="xs" c="dimmed">
                Your default doesn't count here yet. {chosen.asksBecause}
              </Text>
            )}
          </Stack>
        </Radio.Group>
        {accounts.length > 0 && place === NEW && (
          <Checkbox
            label="The new sandbox may use my GitHub connection"
            description={`Any code in there can then read and change every repository that ${
              accounts.length > 1 ? (accounts.find(({ id }) => id === account)?.account ?? "the account below") : "it"
            } reaches${how === "without" ? ", without asking you" : ""}. A private repository below is copied without this too.`}
            checked={withGit}
            onChange={(event) => setWithGit(event.currentTarget.checked)}
          />
        )}
        {machine && full && (
          <Alert color="yellow" title="This session has to wait">
            <Stack gap="sm">
              <Text size="sm">
                {full.reason} You can start the session now. It waits up to a day, and goes on by itself once there is a place.
              </Text>
              {full.for === "share" && <InTheWay machine={machine} />}
            </Stack>
          </Alert>
        )}
        <ConnectionFields
          description={problemsOn(machine, plans) || null}
          placeholder="None that works on this machine"
          connections={connections}
          connection={connection}
          model={model}
          change={(connection, model) => {
            setConnection(connection)
            setModel(model)
          }}
        />
        <Autocomplete
          label="Git repository (optional)"
          description={
            <>
              The agent starts with a copy of it. Leave this empty to start with an empty folder.{" "}
              {accounts.length === 0 && (
                <>
                  For private ones, first{" "}
                  <Anchor component={Link} to="/git" size="xs">
                    connect GitHub
                  </Anchor>
                  .
                </>
              )}
            </>
          }
          placeholder="https://github.com/alex/shop"
          data={suggested}
          limit={20}
          value={repository}
          onChange={setRepository}
          maxLength={500}
          inputMode="url"
          autoCapitalize="none"
          autoComplete="off"
          spellCheck={false}
        />
        {asksFor.length > 0 && (
          <Select
            label="GitHub account"
            description={
              unclear
                ? "Several of your accounts reach this repository. The session works with this one, and its commits have that name."
                : "The session works with this one, and its commits have that name."
            }
            placeholder="Choose one"
            data={asksFor.map(({ id, account }) => ({ value: id, label: account ?? "" }))}
            value={account ?? null}
            onChange={setAccount}
            allowDeselect={false}
            required
          />
        )}
        <TextInput
          label="Branch (optional)"
          placeholder="The repository's usual one"
          value={branch}
          onChange={(event) => setBranch(event.currentTarget.value)}
          maxLength={200}
          autoCapitalize="none"
          autoComplete="off"
          spellCheck={false}
        />
        <Textarea
          label="Prompt"
          placeholder="What should the agent do?"
          value={text}
          onChange={(event) => setText(event.currentTarget.value)}
          onKeyDown={sendWithEnter(send)}
          onPaste={pasteFiles(files)}
          autosize
          minRows={4}
          maxRows={16}
          maxLength={LONGEST_PROMPT}
          required
          data-autofocus
        />
        {again && again.files.length > 0 && files.files.length === 0 && (
          <Alert color="yellow">Add these files again: {again.files.map(inLine).join(", ")}</Alert>
        )}
        <FileList files={files} />
        <Group justify="space-between">
          <AddFiles files={files} labeled />
          <Button type="submit" disabled={!ready} loading={start.isPending}>
            Start
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

function Missing({ to, action, children }: { to: string; action: string; children: ReactNode }) {
  return (
    <Stack align="flex-start">
      <Text>{children}</Text>
      <Button component={Link} to={to}>
        {action}
      </Button>
    </Stack>
  )
}

/** What the person last used with an AI connection. */
const lastModel = (sessions: Session[] | undefined, connection: string | undefined) =>
  sessions?.find(({ aiConnectionId }) => aiConnectionId === connection)?.model ?? ""

/** An AI connection and a model for it. Another connection starts without a chosen model. */
function ConnectionFields(props: {
  description?: string | null
  placeholder?: string
  connections: Connection[]
  connection: string | undefined
  model: string
  change: (connection: string, model?: string) => void
}) {
  const { connections, connection, model, change } = props
  return (
    <>
      <Select
        label="AI connection"
        description={props.description}
        placeholder={props.placeholder ?? "Choose one"}
        data={connections.map(({ id, name }) => ({ value: id, label: name }))}
        value={connection ?? null}
        onChange={(id) => id && change(id)}
        allowDeselect={false}
      />
      {connection && (
        <ModelField
          key={connection}
          connection={connection}
          shared={connections.some(({ id, shared }) => id === connection && shared)}
          value={model}
          change={(model) => change(connection, model)}
        />
      )}
    </>
  )
}

/** Suggests what the service offers. Any other name can be typed, except for shared models. */
export function ModelField(props: { path?: string; connection: string; shared: boolean; value: string; change: (model: string) => void }) {
  const models = useQuery<Model[], Error>({
    queryKey: [`${props.path ?? "/ai-connections"}/${props.connection}/models`],
    staleTime: 10 * 60 * 1000,
    retry: false,
  })
  const names = new Map(models.data?.map(({ id, name }) => [id, name]))
  if (props.shared)
    return (
      <Select
        label="Model"
        placeholder="Choose one"
        description={models.error?.message}
        data={[...names].map(([value, label]) => ({ value, label }))}
        value={names.has(props.value) ? props.value : null}
        onChange={(id) => id && props.change(id)}
        rightSection={models.isFetching && <Loader size="xs" aria-label="Loading models" />}
        allowDeselect={false}
        required
      />
    )
  return (
    <Autocomplete
      label="Model"
      placeholder="Choose or type one"
      description={models.error && `${models.error.message} You can still type a model's name.`}
      data={[...names.keys()]}
      value={props.value}
      onChange={props.change}
      // Shows everything until the person types something new.
      filter={({ options, search }) => {
        const wanted = search.trim().toLowerCase()
        if (names.has(search)) return options
        return options.filter(
          (option) =>
            "value" in option &&
            (option.value.toLowerCase().includes(wanted) || names.get(option.value)?.toLowerCase().includes(wanted)),
        )
      }}
      renderOption={({ option }) => (
        <div>
          <Text size="sm">{names.get(option.value)}</Text>
          {names.get(option.value) !== option.value && (
            <Text size="xs" c="dimmed">
              {option.value}
            </Text>
          )}
        </div>
      )}
      limit={200}
      maxDropdownHeight={300}
      rightSection={models.isFetching && <Loader size="xs" aria-label="Loading models" />}
      required
      maxLength={200}
      autoCapitalize="none"
      autoComplete="off"
      spellCheck={false}
    />
  )
}

/** Shift adds a line instead, and so does Enter on a phone, which has no Shift. */
const sendWithEnter = (send: () => void) => (event: KeyboardEvent) => {
  if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return
  if (window.matchMedia("(pointer: coarse)").matches) return
  event.preventDefault()
  send()
}

export function SessionPage() {
  const id = useParams().id ?? ""
  const session = useApi<OpenSession>(`/sessions/${id}`, 2)
  return <Loaded query={session}>{(session) => <Talk key={session.id} session={session} />}</Loaded>
}

function Talk({ session }: { session: OpenSession }) {
  const { items, working, ready, place, limited, connected } = useConversation(session.id)
  const waiting = session.waiting.filter(({ id }) => !items.some((item) => item.id === id))
  const questions = items.filter((item): item is Question => item.kind === "question" && !item.settled)
  // What the server knows about the session changed along with this.
  useEffect(() => {
    if (ready) client.invalidateQueries({ queryKey: [`/sessions/${session.id}`] })
  }, [working, questions.length, ready])
  const preview = usePreview(session)
  const end = useFollowedEnd([items, waiting.length, ready, session.stoppedBecause, preview.showsChat, preview.showsPreview])
  // Subagents may work longer than the agent itself.
  const stopped = session.endedBecause || session.stoppedBecause
  const problem = session.problem && !isTold(session.problem, items) ? session.problem : null
  const busy = (working || session.state === "working") && !stopped
  // What it says is older than a turn that just began.
  const background = !working && session.background
  const { bot } = session
  return (
    <BesidePreview preview={preview} session={session} isWaiting={questions.length > 0 || session.needsConnection}>
      <Page
        title={titleOf(session)}
        up={[{ to: "/sessions", label: "Sessions" }]}
        action={
          <Group gap="xs">
            <SessionState session={session} />
            {!bot && <WithoutAsking session={session} />}
            {!bot && !session.endedBecause && !["cloning", "notCloned"].includes(session.state) && (
              <>
                {session.sandboxId && (
                  <Button
                    size="xs"
                    variant="default"
                    component={Link}
                    to={filesPage(session.sandboxId, session.folder, session.id)}
                  >
                    Files
                  </Button>
                )}
                <ChangesButton session={session} />
                <PreviewButton preview={preview} />
              </>
            )}
            {!bot && <DeleteButton session={session} />}
          </Group>
        }
        about={
          <>
            {session.modelName} on {session.machineName}
            {session.repository && (
              <span style={{ overflowWrap: "anywhere" }}>
                {" · "}
                {session.repository.replace("https://", "")}
                {session.branch && `, branch ${session.branch}`}
              </span>
            )}
            {bot && (
              <>
                {" · "}
                <Anchor component={Link} to={`/bots/${bot.id}`}>
                  {inLine(bot.name)}
                </Anchor>{" "}
                in {bot.service}
              </>
            )}
            {!bot && session.sandboxId && !session.endedBecause && (
              <>
                {" · "}
                <Anchor component={Link} to={`/sandboxes/${session.sandboxId}`}>
                  Open its sandbox
                </Anchor>
                {" · "}
                <Anchor component={Link} to={terminalsPath(session.sandboxId, session.sharesSandbox ? session.id : "")}>
                  Open a terminal
                </Anchor>
              </>
            )}
            {session.delegation && (
              <>
                {" · "}
                <Anchor component={Link} to={`/plans/${session.delegation}`}>
                  Part of a plan for agents
                </Anchor>
              </>
            )}
            {session.next && (
              <div style={{ overflowWrap: "anywhere" }}>
                From the next prompt on: {session.next.modelName} from “{inLine(session.next.connection)}”
              </div>
            )}
            {tokensOf(session.used) > 0 && <div>Used so far: {inWords(session.used)}.</div>}
            {!bot && (
              <div>
                <WasTold session={session} />
              </div>
            )}
          </>
        }
      >
        <Stack gap="md" role="log" aria-label="Conversation" aria-busy={busy}>
          {!ready && items.length === 0 && <Loader size="sm" aria-label="Loading" />}
          {items.map((item) => (
            <ItemView key={item.id} item={item} />
          ))}
          {waiting.map(({ id, files, ...prompt }) => (
            <Prompt key={id} {...wordsOf(prompt)} files={files} note="Not delivered yet" />
          ))}
          {session.phoneFile && (
            <Alert color="yellow" role="status">
              <Text size="sm" style={{ overflowWrap: "anywhere" }}>
                {session.phoneFile}
              </Text>
            </Alert>
          )}
          {/* Last, so that nobody has to look for them. */}
          {questions.map((question) => (
            <QuestionCard
              key={question.id}
              question={question}
              session={session}
              answered={session.answered.find(({ id }) => id === question.id)?.answer}
            />
          ))}
          {ready && <Missed session={session} />}
          {session.state === "notCloned" ? (
            <NotCloned
              session={session}
              prompt={
                waiting.find(({ message }) => !message) ??
                items.filter((item) => item.kind === "prompt").find(({ from }) => !from)
              }
            />
          ) : session.offline ? null : problem ? (
            <Alert color="yellow">
              <Stack gap="sm">
                <Text size="sm">{problem}</Text>
                {!bot && session.waits?.for === "share" && session.machineId && <InTheWay machine={session.machineId} />}
              </Stack>
            </Alert>
          ) : (
            (busy || (waiting.length > 0 && !stopped)) &&
            questions.length === 0 && (
              <Group gap="xs" c="dimmed">
                <Loader size="xs" type="dots" />
                <Text size="sm" style={{ overflowWrap: "anywhere" }}>
                  {busy
                    ? place
                      ? inLineAt(place, limited)
                      : background || "Working"
                    : session.state === "cloning"
                      ? "Cloning the repository"
                      : (session.sandboxNote ?? "Getting the agent and its sandbox ready")}
                </Text>
              </Group>
            )
          )}
          {session.state === "idle" && <SessionNote session={session} />}
          {session.state === "idle" && background && (
            <Text size="sm" c="dimmed" role="note" style={{ overflowWrap: "anywhere" }}>
              {background}
            </Text>
          )}
          {session.stoppedBecause && (
            <Alert color="yellow" title="The agent isn't working">
              {session.stoppedBecause}
            </Alert>
          )}
          {session.needsConnection &&
            (bot ? (
              <Missing to={`/bots/${bot.id}`} action="Open its page">
                Choose there what the bot answers with.
              </Missing>
            ) : (
              <Reconnect session={session} />
            ))}
          <div ref={end} />
        </Stack>
        <Box pos="sticky" bottom={0} pb="md" bg="var(--mantine-color-body)" style={{ zIndex: 1 }}>
          {!connected && (
            <Alert color="yellow" mb="xs" role="status">
              The connection to the server was lost. Trying again. The agent keeps working.
            </Alert>
          )}
          {session.endedBecause ? (
            <Ended session={session} />
          ) : (
            // Else its owner chooses something else first.
            session.aiConnectionId && !session.modelGone && (
              <Composer
                session={session}
                busy={session.state !== "notCloned" && !background && (busy || waiting.length > 0 || questions.length > 0)}
                canStop={Boolean(background)}
              />
            )
          )}
        </Box>
      </Page>
    </BesidePreview>
  )
}

/** Says so when there may be more than the page shows. */
function Missed({ session }: { session: Session }) {
  const what = missed(session)
  return (
    what && (
      <Alert color="yellow" title={what.title}>
        {what.text}
      </Alert>
    )
  )
}

function DeleteButton({ session }: { session: Session }) {
  const navigate = useNavigate()
  const remove = useChange(() => request("DELETE", `/sessions/${session.id}`), { done: () => navigate("/sessions") })
  const text = [
    "This deletes the conversation for good.",
    session.sandboxId &&
      (session.sharesSandbox
        ? "It also deletes the session's folder with all files in it. Your other sessions there aren't affected."
        : "It also deletes the session's sandbox with all files in it."),
    !session.endedBecause && "If the agent is working, it stops.",
    session.offline &&
      "The machine is offline, so its own copy is deleted once it is back. Until then, the agent may keep working there.",
  ]
  return (
    <Button
      size="xs"
      color="red"
      variant="light"
      loading={remove.isPending}
      onClick={() =>
        confirm({
          title: "Delete this session?",
          text: text.filter(Boolean).join(" "),
          action: "Delete",
          run: () => remove.mutate(),
        })
      }
    >
      Delete
    </Button>
  )
}

/** The agent has nothing to work on yet. */
function NotCloned({ session, prompt }: { session: Session; prompt: { text: string; files: PromptFile[] } | undefined }) {
  const clone = useChange(() => request("POST", `/sessions/${session.id}/clone`))
  const again: Again = {
    machine: session.machineId,
    sandbox: session.sharesSandbox ? session.sandboxId : null,
    connection: session.aiConnectionId,
    model: session.model,
    repository: session.repository ?? "",
    branch: session.branch ?? "",
    text: prompt?.text ?? "",
    files: prompt?.files.map(({ name }) => name) ?? [],
  }
  return (
    <Alert color="red" title="The agent hasn't started">
      <Stack align="flex-start" gap="sm">
        <Text size="sm" style={{ overflowWrap: "anywhere" }}>
          {session.problem}
        </Text>
        <Group gap="xs">
          {/* Without an AI connection, its owner chooses another one first. */}
          {session.aiConnectionId && !session.modelGone && (
            <Button size="xs" onClick={() => clone.mutate()} loading={clone.isPending}>
              Try again
            </Button>
          )}
          <Button size="xs" variant="default" component={Link} to="/sessions/new" state={again}>
            Start over
          </Button>
        </Group>
      </Stack>
    </Alert>
  )
}

function Ended({ session }: { session: OpenSession }) {
  return (
    <Alert color="gray">
      <Group justify="space-between">
        {session.endedBecause}
        {!session.bot && (
          <Button size="xs" component={Link} to="/sessions/new">
            Start another
          </Button>
        )}
      </Group>
    </Alert>
  )
}

/** Has the person choose another AI connection. Nothing else may, because it can cost money. */
function Reconnect({ session }: { session: Session }) {
  const all = useApi<AiConnection[]>("/ai-connections", 30)
  const plans = usePlans()
  // The server refuses to get around a limit with another Claude plan. Only those say until when.
  const isLimited = plans.data?.some(
    ({ id, limitedUntil, machines }) => id === session.aiConnectionId && limitedUntil && machines.some(({ id }) => id === session.machineId),
  )
  const allowed = plans.data?.filter((plan) => !(isLimited && "limitedUntil" in plan)) ?? []
  const connections = choicesOn(session.machineId, all.data ?? [], allowed).filter(
    ({ id }) => id !== session.aiConnectionId || session.modelGone,
  )
  // The session itself says what is wrong with its own.
  const others = allowed.filter(({ id }) => id !== session.aiConnectionId)
  const missing = problemsOn(session.machineId, others)
  const sessions = useApi<Session[]>("/sessions", 30)
  const [chosen, setChosen] = useState<string | null>(null)
  const [typed, setModel] = useState<string>()
  const connection = connections.find(({ id }) => id === chosen)?.id
  const model = typed ?? lastModel(sessions.data, connection)
  const save = useChange(
    () => request("POST", `/sessions/${session.id}/ai-connection`, { aiConnectionId: connection, model }),
    { quiet: true },
  )
  if (all.data && plans.data && connections.length === 0)
    return (
      <Missing to="/ai" action="Add an AI connection">
        You have no other AI connection yet. {missing}
      </Missing>
    )
  return (
    <Paper
      withBorder
      p="sm"
      component="form"
      aria-label="Choose another AI connection"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack gap="xs">
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <ConnectionFields
          description={`It gets the whole conversation with your next prompt. ${missing}`.trim()}
          connections={connections}
          connection={connection}
          model={model}
          change={(connection, model) => {
            setChosen(connection)
            setModel(model)
          }}
        />
        <Group justify="flex-end">
          <Button type="submit" disabled={!connection || !model.trim()} loading={save.isPending}>
            Use this one
          </Button>
        </Group>
      </Stack>
    </Paper>
  )
}

/** Something may be left to stop although the agent isn't busy, such as a command in the background. */
function Composer({ session, busy, canStop }: { session: OpenSession; busy: boolean; canStop: boolean }) {
  const [text, setText] = useState("")
  const files = usePromptFiles()
  const { bot } = session
  const prompt = useChange(
    (prompt: { text: string; files: string[] }) => request("POST", `/sessions/${session.id}/prompts`, prompt),
    {
      quiet: true,
      // They may have written something else or added files meanwhile.
      done: (_, sent) => {
        setText((text) => (text === sent.text ? "" : text))
        files.arrived(sent.files)
      },
    },
  )
  const stop = useChange(() => request("POST", `/sessions/${session.id}/stop`))
  const send = () => {
    if (!text.trim() || !files.ready || prompt.isPending) return
    const chosen = files.take()
    if (chosen) prompt.mutate({ text, files: chosen })
  }
  return (
    <Paper
      withBorder
      p="xs"
      component="form"
      onSubmit={(event) => {
        event.preventDefault()
        send()
      }}
    >
      {/* Before anyone writes anything, because they can't take it back. */}
      {bot && (
        <Text id="who-reads" size="sm" c="light-dark(var(--mantine-color-orange-9), var(--mantine-color-yellow-4))" px="xs" pb={4}>
          {whoReads(bot)}
        </Text>
      )}
      <FileList files={files} />
      {session.workedHours && (
        <Text size="sm" role="note" px="xs" pb={4}>
          The agent has {worked(session.workedHours)} {bot ? "since anyone last wrote here" : "without you"}.{" "}
          <Anchor component={Link} to="/new-sessions" size="sm">
            Choose when you hear of that
          </Anchor>
        </Text>
      )}
      <Group align="flex-end" gap="xs" wrap="nowrap">
        {!bot && <AddFiles files={files} />}
        <Textarea
          aria-label="Prompt"
          aria-describedby={bot && "who-reads"}
          placeholder={busy ? "Correct it" : "Ask for something else"}
          variant="unstyled"
          value={text}
          onChange={(event) => setText(event.currentTarget.value)}
          onKeyDown={sendWithEnter(send)}
          onPaste={bot ? undefined : pasteFiles(files)}
          autosize
          minRows={1}
          maxRows={8}
          maxLength={bot ? LONGEST_IN_THREAD : LONGEST_PROMPT}
          style={{ flex: 1 }}
          px="xs"
        />
        {(busy || canStop || session.stopping) && (
          <Button variant="light" color="red" onClick={() => stop.mutate()} loading={stop.isPending || session.stopping}>
            Stop
          </Button>
        )}
        <Button type="submit" disabled={!text.trim() || !files.ready} loading={prompt.isPending}>
          Send
        </Button>
      </Group>
      {!bot && <HowToWork session={session} />}
      {prompt.error && (
        <Text c="red" size="sm" role="alert" px="xs" pt={4}>
          {prompt.error.message}
        </Text>
      )}
    </Paper>
  )
}

/** Keeps the end in view as more arrives, unless the person scrolled up to read. */
function useFollowedEnd(changes: unknown[]) {
  const end = useRef<HTMLDivElement>(null)
  const atEnd = useRef(true)
  useEffect(() => {
    const scrolled = () => {
      const page = document.documentElement
      atEnd.current = page.scrollHeight - window.innerHeight - window.scrollY < 80
    }
    window.addEventListener("scroll", scrolled, { passive: true })
    return () => window.removeEventListener("scroll", scrolled)
  }, [])
  useLayoutEffect(() => {
    if (atEnd.current) window.scrollTo(0, document.documentElement.scrollHeight)
  }, changes)
  return end
}
