import { Alert, Badge, Button, Group, List, Loader, Stack, Text } from "@mantine/core"
import { useQuery } from "@tanstack/react-query"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useNavigate, useParams, useSearchParams } from "react-router"

import { type GitConnection, type Machine, request, type Sandbox, useApi, useChange } from "../api"
import { GH_NEEDS, mayReach } from "../network"
import { Loaded, NotFound, Page, Setting } from "../parts"
import { RunButton, SandboxState } from "./sandboxes"
import { isAt, Shown, terminalsPath } from "./terminals"

type Login = "works" | "none" | "ended" | "missing" | "unknown"
/** The server knows the command of each, so an address can't start anything else. */
type Tool = "npm" | "gh"

const TOOLS = {
  npm: {
    title: "npm",
    about: "For private packages, and to publish your own.",
    before: "Agents and other programs there can use it, also to publish your packages.",
    steps: ["Open the link that npm shows, and sign in there.", "Come back here. npm goes on by itself, so you don't have to press anything."],
    sites: ["npmjs.com"],
    needs: ["registry.npmjs.org"],
    unless: "This doesn't matter if you use another registry.",
    elsewhere: "This address isn't at npmjs.com. Only sign in there if you use that registry.",
  },
  gh: {
    title: "gh",
    about: "GitHub's own tool, for pull requests in other people's projects.",
    before: "Agents and other programs there can use it for all repositories of your GitHub account, not only for some that you choose.",
    steps: [
      "Answer whether git should use this login too, and press Enter.",
      "Copy the code that gh shows. Then press Enter again. It can't open a browser here, and that's fine.",
      "Open the link and enter the code there.",
      "Come back here. gh goes on by itself.",
    ],
    sites: ["github.com"],
    needs: ["github.com", GH_NEEDS],
    unless: "",
    elsewhere: "This address isn't at github.com. Don't sign in there or enter anything.",
  },
} as const

const isTool = (tool: string | undefined): tool is Tool => tool !== undefined && tool in TOOLS
const isRunning = (sandbox: Sandbox, machine: Machine | undefined) => sandbox.state === "running" && machine?.state !== "offline"

/** Asks the tool itself, so only once for each page. */
const useLogin = (sandbox: string, tool: Tool, running: boolean) =>
  useQuery<Login, Error>({
    queryKey: [`/sandboxes/${sandbox}/logins/${tool}`],
    enabled: running,
    staleTime: 60_000,
    refetchOnWindowFocus: false,
  })

const usesConnection = (sandbox: Sandbox, git: GitConnection[] | undefined) =>
  git?.some(({ signedIn, sandboxes }) => signedIn && sandboxes.some(({ id, allowed }) => id === sandbox.id && allowed)) ?? false

/** What someone has to know about the login, if there is anything. */
function sentence(tool: Tool, login: Login | undefined) {
  const { title } = TOOLS[tool]
  if (login === "unknown") return `We couldn't check your ${title} login. It may still work, so only sign in again if ${title} says that you have to.`
  if (login === "ended") return `Your ${title} login doesn't work any more.`
  if (login === "missing") return `This sandbox's image doesn't have ${title}.`
  return undefined
}

/** What signing in needs, but this machine doesn't allow. */
function blocked(tool: Tool, sandbox: Sandbox, machine: Machine) {
  const { title, needs, unless } = TOOLS[tool]
  const missing = needs.filter((site) => !mayReach(sandbox, machine, site))
  if (missing.length === 0) return undefined
  const them = missing.length === 1 ? "it" : "them"
  return `Signing in to ${title} doesn't work here, because sandboxes on this machine may not connect to ${missing.join(" and ")}. Ask an administrator to add ${them} to the machine's approved destinations. ${unless}`.trim()
}

function LoginState({ login }: { login: Login | undefined }) {
  if (!login) return <Loader size="xs" aria-label="Checking" />
  const [label, color] = {
    works: ["Signed in", "green"],
    none: ["Not signed in", "gray"],
    ended: ["Login ended", "yellow"],
    missing: ["Not there", "gray"],
    unknown: ["Can't be checked", "gray"],
  }[login] as [string, string]
  return (
    <Badge variant="light" color={color}>
      {label}
    </Badge>
  )
}

/** `place` names the sandbox in a way that nothing else on the page has. */
type OthersProps = { sandbox: Sandbox; machine: Machine; place: string; git: GitConnection[] | undefined }

/** The sign-ins that live in the sandbox itself. */
export function OtherSignIns({ sandbox, machine, place, git }: OthersProps) {
  if (!isRunning(sandbox, machine))
    return (
      <Setting title="Other sign-ins" about="Such as npm. Unknown, because the sandbox isn't running. They are still there once it runs again.">
        {null}
      </Setting>
    )
  return (
    <>
      <ToolRow tool="npm" sandbox={sandbox} machine={machine} place={place} />
      <ToolRow
        tool="gh"
        sandbox={sandbox}
        machine={machine}
        place={place}
        note={usesConnection(sandbox, git) ? "You probably don't need this, because your GitHub connection is on for this sandbox." : undefined}
      />
      <Setting title="Another one" about="Any other tool, with its own command. We can't check whether such a login still works.">
        <Button size="xs" variant="default" component={Link} to={terminalsPath(sandbox.id)} aria-label={`Open a terminal on ${place}`}>
          Open a terminal
        </Button>
      </Setting>
    </>
  )
}

function ToolRow({ tool, sandbox, machine, place, note }: Omit<OthersProps, "git"> & { tool: Tool; note?: string }) {
  const { title, about } = TOOLS[tool]
  const asked = useLogin(sandbox.id, tool, true)
  const login = asked.error ? "unknown" : asked.data
  const canSignIn = login && login !== "works" && login !== "missing"
  return (
    <Setting title={title} about={[about, sentence(tool, login), canSignIn && (blocked(tool, sandbox, machine) ?? note)].filter(Boolean).join(" ")}>
      <Group gap="sm">
        <LoginState login={login} />
        {canSignIn && (
          <Button
            size="xs"
            variant="default"
            component={Link}
            to={`/sandboxes/${sandbox.id}/logins/${tool}?from=set-up`}
            aria-label={`Sign in to ${title} on ${place}`}
          >
            Sign in
          </Button>
        )}
      </Group>
    </Setting>
  )
}

export function LoginPage() {
  const { id = "", tool } = useParams()
  const sandbox = useApi<Sandbox>(`/sandboxes/${id}`, 2)
  if (!isTool(tool)) return <NotFound />
  return <Loaded query={sandbox}>{(sandbox) => <SignIn key={`${sandbox.id} ${tool}`} sandbox={sandbox} tool={tool} />}</Loaded>
}

type Terminal = { id: string; login: Tool | null }

function SignIn({ sandbox, tool }: { sandbox: Sandbox; tool: Tool }) {
  const { title, before, steps, sites, elsewhere } = TOOLS[tool]
  const navigate = useNavigate()
  const [address] = useSearchParams()
  const machine = useApi<Machine>(`/machines/${sandbox.machineId}`)
  const git = useApi<GitConnection[]>("/git-connections")
  const running = isRunning(sandbox, machine.data)
  const asked = useLogin(sandbox.id, tool, running)
  const login = asked.error ? "unknown" : asked.data
  const back =
    address.get("from") === "set-up"
      ? { to: "/set-up", label: "Set up your machines" }
      : { to: `/sandboxes/${sandbox.id}`, label: sandbox.name }

  /** Counts the terminals that were shown here, because all have the same address. */
  const [shown, setShown] = useState<{ id: string; count: number }>()
  const show = (id: string) => setShown((last) => ({ id, count: (last?.count ?? 0) + 1 }))
  const terminals = `/sandboxes/${sandbox.id}/terminals`
  const open = useApi<Terminal[]>(running && !shown ? terminals : undefined)
  const found = open.data?.find((one) => one.login === tool)?.id
  useEffect(() => {
    if (found && !shown) show(found)
  }, [found])
  const start = useChange(
    () => request<{ id: string }>("POST", `/sandboxes/${sandbox.id}/logins/${tool}`, { size: { columns: 80, rows: 24 } }),
    { done: ({ id }) => show(id) },
  )
  const cancel = useChange(() => request("POST", `${terminals}/${shown?.id}/end`, { unlessBusy: false }), { done: () => navigate(back.to) })

  const button = (label: string) => (
    <Button loading={start.isPending} onClick={() => start.mutate()}>
      {label}
    </Button>
  )
  const done = (
    <Stack align="flex-start">
      <Alert color="green" role="status" title="Signed in">
        {title} works in this sandbox now, also for your agents there.
      </Alert>
      <Button component={Link} to={back.to}>
        Back to {back.label}
      </Button>
    </Stack>
  )
  const content = () => {
    if (!running)
      return (
        <Stack align="flex-start">
          <Text>You can sign in once this sandbox runs.</Text>
          <SandboxState sandbox={sandbox} offline={machine.data?.state === "offline"} />
          {(sandbox.state === "stopped" || sandbox.state === "failed") && <RunButton sandbox={sandbox} machine={machine.data} />}
        </Stack>
      )
    if (shown)
      return (
        <Stack>
          <List type="ordered" size="sm">
            {steps.map((step) => (
              <List.Item key={step}>{step}</List.Item>
            ))}
          </List>
          <Shown
            key={shown.count}
            path={`${terminals}/${shown.id}`}
            author={title}
            warning={(address) => (isAt(address, sites) ? undefined : elsewhere)}
            link="Open the link"
            height="max(200px, 36dvh)"
            ended={(exit) => <Ended exit={exit} tool={tool} sandbox={sandbox} done={done} again={button("Sign in again")} />}
            close={
              <Button size="compact-sm" variant="default" loading={cancel.isPending} onClick={() => cancel.mutate()}>
                Cancel
              </Button>
            }
          />
          <Text size="sm" c="dimmed">
            The server passes this on, so whoever runs it could read along or change the link. Nothing is recorded. After 15
            minutes without you, this ends.
          </Text>
        </Stack>
      )
    if (login === "missing") return <Text>{sentence(tool, login)} Install it there first, or ask an administrator for an image that has it.</Text>
    return (
      <Stack align="flex-start">
        <LoginState login={login} />
        {sentence(tool, login) && <Text>{sentence(tool, login)}</Text>}
        <Text>
          {title} keeps the login in this sandbox. {before}
        </Text>
        {tool === "gh" && (
          <Text>
            It also asks whether <b>git</b> should use the login. If you say yes, <b>git</b> in this sandbox uses it for all of
            github.com, instead of the GitHub connection.
          </Text>
        )}
        {tool === "gh" && usesConnection(sandbox, git.data) && (
          <Alert color="blue">
            Your GitHub connection is on for this sandbox, so you probably don't need this. Signing in to gh is for pull
            requests in other people's projects.
          </Alert>
        )}
        {machine.data && blocked(tool, sandbox, machine.data) && (
          <Alert color="yellow" role="note">
            {blocked(tool, sandbox, machine.data)}
          </Alert>
        )}
        {button(login === "works" ? "Sign in again" : `Sign in to ${title}`)}
      </Stack>
    )
  }
  return (
    <Page title={`Sign in to ${title}`} up={[back]} about={machine.data && `In ${machine.data.personal.length > 1 ? sandbox.name : "your sandbox"} on ${machine.data.name}`}>
      {machine.isPending ? null : content()}
    </Page>
  )
}

type EndedProps = { exit?: number; tool: Tool; sandbox: Sandbox; done: ReactNode; again: ReactNode }

/** What the tool says at the end doesn't matter. The login itself is asked again. */
function Ended({ exit, tool, sandbox, done, again }: EndedProps) {
  const asked = useLogin(sandbox.id, tool, false)
  const [checked, setChecked] = useState(false)
  useEffect(() => {
    void asked.refetch().then(() => setChecked(true))
  }, [])
  const login = asked.error ? "unknown" : asked.data
  if (!checked)
    return (
      <Alert color="blue" role="status" icon={<Loader size="xs" />}>
        Checking your login.
      </Alert>
    )
  if (login === "works") return done
  return (
    <Stack gap="sm" align="flex-start">
      <Alert color="yellow" role="status" title={login === "unknown" && exit === 0 ? "This may have worked" : "You aren't signed in"}>
        {sentence(tool, login) ?? `${TOOLS[tool].title} ended before that.`} What it said last is below.
      </Alert>
      {again}
    </Stack>
  )
}
