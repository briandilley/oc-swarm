import { Alert, Button, Group, List, Loader, Menu, Progress, Stack, Text } from "@mantine/core"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"

import { type ClaudePlan, request, useApi, useChange } from "../api"
import { confirm, Loaded, Page } from "../parts"
import { BeforeSigningIn, FIRST_NAME, machinesOf, SignOutOfClaude } from "./ai"
import { ChooseComputer, useWayBack } from "./plan-sign-in"
import { isAt, Shown } from "./terminals"

/** The daemon looks at a new login within a second, and then asks Claude Code about it. */
const LONGEST_CHECK = 15_000

export function NewClaudeSignIn() {
  return (
    <Page title="Sign in to Claude" up={[useWayBack()]} about="So that your agents can use your own Claude plan.">
      <BeforeSigningIn />
      <ChooseComputer path="/claude-plans" page="/ai/claude" firstName={FIRST_NAME} aboutName="To tell your plans apart. Only you see it." />
    </Page>
  )
}

/** One plan's sign-in, from the download to the end. People can leave and come back at any point,
 * also in another browser. */
export function ClaudeSignInPage() {
  const id = useParams().id ?? ""
  const plans = useApi<ClaudePlan[]>("/claude-plans", 2)
  const back = useWayBack()
  return (
    <Loaded query={plans}>
      {(plans) => {
        const plan = plans.find((one) => one.id === id)
        return (
          <Page title="Sign in to Claude" up={[back]} about={plan && [plan.name, machinesOf(plan)].filter(Boolean).join(", on ")}>
            {plan ? <SignIn key={id} plan={plan} /> : <Over />}
          </Page>
        )
      }}
    </Loaded>
  )
}

const Over = () => (
  <Stack align="flex-start">
    This sign-in is over, and nothing of it is left.
    <Button component={Link} to={`/ai/claude${useWayBack().also}`}>
      Start again
    </Button>
  </Stack>
)

type Account = "plan" | "sso" | "console"
/** How the daemon's program ends a sign-in with an account that pays for each use. */
const PAYS = 64

function SignIn({ plan }: { plan: ClaudePlan }) {
  const path = `/claude-plans/${plan.id}/sign-in`
  const navigate = useNavigate()
  const back = useWayBack()
  /** Counts the terminals that were shown here, because all have the same address. */
  const [shown, setShown] = useState(0)
  const found = useApi<{ running: boolean }>(plan.canSignIn && !shown ? path : undefined)
  const start = useChange((account: Account) => request("POST", path, { account, size: { columns: 80, rows: 24 } }), {
    done: () => setShown((count) => count + 1),
  })
  useEffect(() => {
    if (found.data?.running) setShown((count) => count || 1)
  }, [found.data])
  const again = useChange(() => request("POST", `/claude-plans/${plan.id}/start`, { machineId: plan.machines[0]?.id }))
  const cancel = useChange(() => request("DELETE", path), { done: () => navigate(back.to) })

  const stop = (
    <Button variant="default" loading={cancel.isPending} onClick={() => cancel.mutate()}>
      Cancel
    </Button>
  )
  const ways = <Ways start={(account) => start.mutate(account)} starting={start.isPending} />
  // Such as a login that ended, or one that pays for each use.
  const unusable = plan.login && plan.problem && (
    <Alert color="yellow" role="status">
      <Stack align="flex-start" gap="sm">
        {plan.problem}
        <SignOutOfClaude plan={plan} />
      </Stack>
    </Alert>
  )

  if (plan.signingOut)
    return <Text>Claude is being signed out on this computer. You can sign in again once that is done, which needs the computer to be online.</Text>
  if (plan.signedIn)
    return (
      <Stack align="flex-start">
        <Alert color="green" role="status" title="Signed in">
          Your agents on {machinesOf(plan)} can use {plan.name} now.
        </Alert>
        <Button component={Link} to={back.to}>
          Back to {back.label}
        </Button>
      </Stack>
    )
  if (shown > 0)
    return (
      <Stack>
        <List type="ordered" size="sm">
          <List.Item>Open the link that Claude Code shows, and sign in there.</List.Item>
          <List.Item>Copy the code that you get.</List.Item>
          <List.Item>Come back here, paste it below and press Send.</List.Item>
        </List>
        <Shown
          key={shown}
          path={path}
          author="Claude Code"
          warning={(address) => (isAt(address, SITES) ? undefined : ELSEWHERE)}
          link="Open the link"
          box="Code from Claude"
          height="max(200px, 36dvh)"
          ended={(exit) =>
            exit === undefined ? (
              ways
            ) : exit === 0 ? (
              <Checking>
                {unusable || <Alert color="yellow">Claude Code has finished, but there is no login that works.</Alert>}
                {ways}
              </Checking>
            ) : exit === PAYS ? (
              <Stack gap="sm">
                <Alert color="yellow" role="status" title="Agents can't use this account">
                  You signed in with an Anthropic Console account, which pays for each use. Agents here only use a login that
                  belongs to a plan, so nothing was changed. Sign in with your plan, or add an AI connection with an API key.
                </Alert>
                {ways}
              </Stack>
            ) : (
              <Stack gap="sm">
                <Alert color="yellow" role="status" title="You aren't signed in">
                  Claude Code ended before that. What it said last is below.
                </Alert>
                {ways}
              </Stack>
            )
          }
          close={stop}
        />
        <Text size="sm" c="dimmed">
          The server passes this on, so whoever runs it could read along or change the link. Nothing is recorded. Your
          finished login never passes through the server. After 15 minutes without you, this ends.
        </Text>
      </Stack>
    )
  if (plan.preparing !== null)
    return (
      <Stack>
        <BeforeSigningIn />
        <Text role="status">
          {plan.preparing < 100
            ? `Claude Code is on its way to that computer. ${plan.preparing}% has arrived. You can leave this page and come back.`
            : "Claude Code has arrived and starts now."}
        </Text>
        <Progress value={plan.preparing} aria-label="Download of Claude Code" />
        <div>{stop}</div>
      </Stack>
    )
  if (plan.canSignIn)
    return (
      <Stack>
        <BeforeSigningIn />
        {unusable || <Text role="status">Claude Code is ready. You have 15 minutes to sign in, and can start again after that.</Text>}
        <Group>
          {ways}
          {stop}
        </Group>
      </Stack>
    )
  return (
    <Stack>
      <Alert color="yellow" role="status">
        {plan.problem ?? "This sign-in is over."}
      </Alert>
      <Group>
        <Button disabled={plan.machines.length === 0} loading={again.isPending} onClick={() => again.mutate()}>
          Start again
        </Button>
        <SignOutOfClaude plan={plan} />
      </Group>
    </Stack>
  )
}

function Ways({ start, starting }: { start: (account: Account) => void; starting: boolean }) {
  return (
    <Group>
      <Button loading={starting} onClick={() => start("plan")}>
        Sign in with your plan
      </Button>
      <Menu position="bottom-start">
        <Menu.Target>
          <Button variant="default" disabled={starting}>
            Other ways
          </Button>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Item onClick={() => start("sso")}>Single sign-on of your organization</Menu.Item>
          <Menu.Item
            onClick={() =>
              confirm({
                title: "Agents can't use a Console account here",
                text: "An Anthropic Console account pays for each use, and agents here only use a Claude login that belongs to a plan. You can sign in with it, but no agent will use it, and nothing here changes. To pay for each use, add an AI connection with an API key instead.",
                action: "Sign in anyway",
                run: () => start("console"),
              })
            }
          >
            Anthropic Console account, not for agents
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
    </Group>
  )
}

/** Claude Code says that it worked, and the server hears of it a moment later. */
function Checking({ children }: { children: ReactNode }) {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), LONGEST_CHECK)
    return () => clearTimeout(timer)
  }, [])
  if (late) return <Stack gap="sm">{children}</Stack>
  return (
    <Alert color="blue" role="status" icon={<Loader size="xs" />}>
      Claude Code has finished. Checking your login.
    </Alert>
  )
}

const SITES = ["claude.ai", "claude.com", "anthropic.com"]
const ELSEWHERE = "This address isn't at claude.ai, claude.com or anthropic.com. Don't sign in there or enter anything."
