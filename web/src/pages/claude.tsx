import { Alert, Button, Group, List, Loader, Menu, Progress, Stack, Text } from "@mantine/core"
import { type ReactNode, useEffect, useState } from "react"

import { type ClaudePlan, request, useApi, useChange } from "../api"
import { confirm, Page } from "../parts"
import { BeforeSigningIn, SignOutOfClaude } from "./ai"
import { type Answer, ChooseComputers, CLAUDE, Done, getNextReady, Instead, IsItTheSame, on, Over, SameAsThere, SignInPage, type Step, useGoOn, useKept, useWayBack, useWhose } from "./plan-sign-in"
import { isAt, Shown } from "./terminals"

/** The daemon looks at a new login within a second, and then asks Claude Code about it. */
const LONGEST_CHECK = 15_000

export function NewClaudeSignIn() {
  const service = useWhose(CLAUDE)
  return (
    <Page title={service.title} up={[useWayBack()]} about={service.about}>
      <BeforeSigningIn />
      <ChooseComputers service={service} />
    </Page>
  )
}

/** One plan's sign-in, from the download to the end, on one computer after the other. */
export function ClaudeSignInPage() {
  const service = useWhose(CLAUDE)
  return (
    <SignInPage<ClaudePlan> service={service}>
      {(step) => (step.plan ? <OnComputer key={`${step.id} ${step.machine}`} step={step} /> : <Over service={service} />)}
    </SignInPage>
  )
}

function OnComputer({ step }: { step: Step<ClaudePlan> }) {
  const { service, plan, login, machine, where, others, next } = step
  const [answer, setAnswer] = useState<Answer>()
  const { problem } = useKept()
  const start = useGoOn(step)
  const isReady = Boolean(login?.canSignIn || login?.signedIn)
  // The download takes minutes, so the next computer already begins with it.
  useEffect(() => {
    if (isReady) getNextReady(step)
  }, [isReady, next?.machine])
  if (typeof answer === "object") return <Done step={{ ...step, offer: undefined, summary: "" }} text={`${service.agents} on ${where} can use ${answer.name} now.`} />
  if (login?.signedIn && !login.signingOut)
    return login.unsure && !answer ? (
      <IsItTheSame
        step={step}
        question={`Did you use the same Claude account as on ${others?.where ?? "your other computers"}? We can't see that.`}
        answered={setAnswer}
      />
    ) : (
      <Done step={step} text={`${service.agents} on ${where} can use ${login.name} now.`} />
    )
  const same = (
    <SameAsThere step={step} check={({ where }) => `Use the same account as on ${where}. Claude's page shows which account it is before you approve.`} />
  )
  // As long as the request goes that makes it, it would lead back someone who cancels.
  if (login && !start.isPending) return <SignIn step={step} plan={login} same={same} />
  return (
    <Stack align="flex-start">
      <BeforeSigningIn />
      {same}
      {problem && (
        <Alert color="yellow" role="status">
          {problem}
        </Alert>
      )}
      <Group>
        <Button disabled={!machine || !plan} loading={start.isPending} onClick={() => machine && start.mutate({ machine, login })}>
          {problem ? "Try again" : "Continue"}
        </Button>
        <Instead step={step} cancel={async () => {}} wait={start.isPending} />
      </Group>
    </Stack>
  )
}

type Account = "plan" | "sso" | "console"
/** How the daemon's program ends a sign-in with an account that pays for each use. */
const PAYS = 64

function SignIn({ step, plan, same }: { step: Step<ClaudePlan>; plan: ClaudePlan; same: ReactNode }) {
  const { machine, service } = step
  const path = `${service.path}/${plan.id}/sign-in${on(machine)}`
  /** Counts the terminals that were shown here, because all have the same address. */
  const [shown, setShown] = useState(0)
  const found = useApi<{ running: boolean }>(plan.canSignIn && !shown ? path : undefined)
  const start = useChange((account: Account) => request("POST", path, { account, size: { columns: 80, rows: 24 } }), {
    done: () => setShown((count) => count + 1),
  })
  useEffect(() => {
    if (found.data?.running) setShown((count) => count || 1)
  }, [found.data])
  const again = useGoOn(step)
  const stop = <Instead step={step} cancel={() => request("DELETE", path)} wait={again.isPending} />
  /** Only this one is meant, if they have it elsewhere too. */
  const there = step.others && step.where
  const ways = <Ways start={(account) => start.mutate(account)} starting={start.isPending} />
  // Such as a login that ended, or one that pays for each use.
  const unusable = plan.login && plan.problem && (
    <Alert color="yellow" role="status">
      <Stack align="flex-start" gap="sm">
        {plan.problem}
        <SignOutOfClaude plan={plan} where={there} service={service} />
      </Stack>
    </Alert>
  )

  if (plan.signingOut)
    return <Text>Claude is being signed out on this computer. You can sign in again once that is done, which needs the computer to be online.</Text>
  if (shown > 0)
    return (
      <Stack>
        {same}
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
          close={<Group>{stop}</Group>}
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
        {same}
        <Text role="status">
          {plan.preparing < 100
            ? `Claude Code is on its way to that computer. ${plan.preparing}% has arrived. You can leave this page and come back.`
            : "Claude Code has arrived and starts now."}
        </Text>
        <Progress value={plan.preparing} aria-label="Download of Claude Code" />
        <Group>{stop}</Group>
      </Stack>
    )
  if (plan.canSignIn)
    return (
      <Stack>
        <BeforeSigningIn />
        {same}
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
        <Button disabled={!machine} loading={again.isPending} onClick={() => machine && again.mutate({ machine, login: plan })}>
          Start again
        </Button>
        <SignOutOfClaude plan={plan} where={there} service={service} />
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
