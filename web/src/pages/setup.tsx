import { Alert, Button, Checkbox, Divider, Group, Loader, Stack, Text } from "@mantine/core"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useSearchParams } from "react-router"

import { inList, type PlanOf, plansOf } from "../../../plugin/src/computers"
import { CHATGPT_PLANS, type ChatgptPlan, CLAUDE_PLANS, type ClaudePlan, client, type GitConnection, type Machine, request, type Sandbox, useApi } from "../api"
import { DIRECTLY } from "../network"
import { Empty, Loaded, openForm, Page, Section, Setting } from "../parts"
import { AccountState, PlanState } from "./ai"
import { GitSwitch, nameOf, whatItReaches } from "./git"
import { OtherSignIns } from "./logins"
import { CHATGPT, CLAUDE, signInAt } from "./plan-sign-in"
import { GoesAway, RunButton, SandboxState } from "./sandboxes"

/** Where people get their machines ready, once for each. Everything they see here comes from the
 * server, so they can leave and come back, also on another device. */
export function SetUpMachines() {
  const machines = useApi<Machine[]>("/machines", 2)
  const sandboxes = useApi<Sandbox[]>("/sandboxes", 2)
  const plans = useApi<ClaudePlan[]>(CLAUDE_PLANS, 2)
  const accounts = useApi<ChatgptPlan[]>(CHATGPT_PLANS, 2)
  const git = useApi<GitConnection[]>("/git-connections")
  return (
    <Page
      title="Set up your machines"
      up={[{ to: "/", label: "Your machines" }]}
      about="You do this once for each machine. OpenCode then offers the ones that you set up."
    >
      <Loaded query={machines}>
        {(machines) => (
          <Loaded query={sandboxes}>
            {(sandboxes) => (
              <Loaded query={plans}>
                {(plans) => (
                  <>
                    <Pick machines={machines} />
                    {machines.filter(isSetUp).map((machine) => (
                      <Card
                        key={machine.id}
                        machine={machine}
                        machines={machines}
                        sandboxes={sandboxes}
                        plans={plans}
                        accounts={accounts.data}
                        git={git.data}
                      />
                    ))}
                  </>
                )}
              </Loaded>
            )}
          </Loaded>
        )}
      </Loaded>
    </Page>
  )
}

const isSetUp = ({ personal }: Machine) => personal.length > 0

const whyNot = ({ state, unavailable }: Machine) =>
  state === "offline" ? "Offline. You can set it up once it's back." : (unavailable ?? undefined)

/** What someone should know first, although they can set it up. */
const note = ({ full, noAgents, direct }: Machine) =>
  [direct && `${DIRECTLY}, which keeps less apart than a container or virtual machine.`, full && `${full.reason} You can still set it up, and it starts later.`, noAgents].filter(Boolean).join(" ")

/** The machines that aren't set up. Each starts by itself, so none waits for another. */
function Pick({ machines }: { machines: Machine[] }) {
  const [address, setAddress] = useSearchParams()
  const [picked, setPicked] = useState(() => address.getAll("machine"))
  // So that a reload keeps them. The server only hears of machines that the person sets up.
  useEffect(() => setAddress({ machine: picked }, { replace: true }), [picked])
  const [starting, setStarting] = useState<string[]>([])
  const [problems, setProblems] = useState<Record<string, string>>({})
  const left = machines.filter((machine) => !isSetUp(machine))
  const chosen = left.filter((machine) => picked.includes(machine.id) && !whyNot(machine) && !starting.includes(machine.id))

  const start = async ({ id }: Machine) => {
    setStarting((all) => [...all, id])
    setProblems(({ [id]: _, ...others }) => others)
    try {
      await request("POST", `/machines/${id}/set-up`)
      setPicked((all) => all.filter((one) => one !== id))
      await client.invalidateQueries()
    } catch (error) {
      setProblems((all) => ({ ...all, [id]: (error as Error).message }))
    }
    setStarting((all) => all.filter((one) => one !== id))
  }

  if (machines.length === 0) return <Empty>You don't have access to any machines yet. Ask an administrator to add you to one.</Empty>
  if (left.length === 0) return null
  return (
    <Section title="Not set up yet" about="You get a sandbox on each, which keeps your files, tools and sign-ins. Nothing starts before you press the button.">
      <Stack align="flex-start">
        {left.map((machine) => {
          const { id, name } = machine
          const problem = problems[id]
          return (
            <Stack key={id} gap="xs">
              <Group gap="sm">
                <Checkbox
                  label={name}
                  description={whyNot(machine) ?? note(machine)}
                  checked={picked.includes(id) && !whyNot(machine)}
                  disabled={Boolean(whyNot(machine)) || starting.includes(id)}
                  onChange={(event) => {
                    const { checked } = event.currentTarget
                    setPicked((all) => (checked ? [...all, id] : all.filter((one) => one !== id)))
                  }}
                />
                {starting.includes(id) && <Loader size="xs" aria-label={`Setting up ${name}`} />}
              </Group>
              {problem && (
                <Alert color="red" role="alert" title={`${name} isn't set up`}>
                  <Stack gap="xs" align="flex-start">
                    {problem}
                    <Button size="compact-sm" variant="default" aria-label={`Try ${name} again`} onClick={() => void start(machine)}>
                      Try again
                    </Button>
                  </Stack>
                </Alert>
              )}
            </Stack>
          )
        })}
        <Button disabled={chosen.length === 0} onClick={() => chosen.forEach((machine) => void start(machine))}>
          {chosen.length === 0 ? "Set up" : chosen.length === 1 ? `Set up ${chosen[0]?.name}` : `Set up ${chosen.length} machines`}
        </Button>
      </Stack>
    </Section>
  )
}

type CardProps = {
  machine: Machine
  machines: Machine[]
  sandboxes: Sandbox[]
  plans: ClaudePlan[]
  accounts: ChatgptPlan[] | undefined
  git: GitConnection[] | undefined
}

/** What is done and what is left on one machine. Logins for AI count for all sandboxes there. */
function Card({ machine, machines, sandboxes, plans, accounts, git }: CardProps) {
  const here = plans.filter((plan) => worksOn(plan, machine))
  const elsewhere = notOn(plans, machine)
  // A login that nothing else here needs would stay on that computer without being noticed.
  const others = machines.filter((one) => one.id !== machine.id && isSetUp(one))
  const unneeded = here.filter((plan) => plan.login && !plan.signingOut && !others.some((one) => worksOn(plan, one)))
  const own = machine.personal.map(({ id }) => sandboxes.find((one) => one.id === id))
  const [only] = own.length === 1 ? own : []
  const ai = (
    <>
      {machine.noAgents ? (
        <Setting title="Claude plan" about={machine.noAgents}>
          {null}
        </Setting>
      ) : here.length + elsewhere.length === 0 ? (
        <Claude about="Your own plan, such as Pro or Max. You sign in once for each computer, for all your machines there. You can skip this and do it later.">
          <Text size="sm">Not signed in</Text>
          <SignIn to={`/ai/claude?machine=${machine.id}&from=set-up`} machine={machine} />
        </Claude>
      ) : (
        <>
          {here.map((plan) => (
            <Claude key={plan.id} name={plan.name} about={onceFor(plan, machine)}>
              <div style={{ maxWidth: 320 }}>
                <PlanState plan={plan} />
              </div>
              {!plan.signedIn && !plan.signingOut && <SignIn to={signInAt(CLAUDE, plan.id, machine.id, [], "set-up")} name={plan.name} machine={machine} />}
            </Claude>
          ))}
          {elsewhere.map((plan) => (
            <Claude key={plan.id} name={plan.name} about={onlyAt(plan)}>
              <SignIn to={signInAt(CLAUDE, plan.id, machine.id, [], "set-up")} name={plan.name} machine={machine} />
            </Claude>
          ))}
        </>
      )}
      {accounts && <Chatgpt accounts={accounts} machine={machine} />}
    </>
  )
  return (
    <Section
      title={machine.name}
      action={
        only && (
          <Button
            size="xs"
            color="red"
            variant="light"
            aria-label={`Remove ${machine.name}`}
            onClick={() =>
              openForm(`Remove ${machine.name} from your machines?`, <GoesAway sandbox={only} machine={machine} remove={unneeded} />)
            }
          >
            Remove
          </Button>
        )
      }
    >
      {own.length === 1 ? (
        <>
          <State title="Your sandbox" about="All your sessions on this machine can work here." sandbox={only} machine={machine} />
          {git && only && <GitHub git={git} sandbox={only} place={machine.name} />}
          {ai}
          {only && <OtherSignIns sandbox={only} machine={machine} place={machine.name} git={git} />}
        </>
      ) : (
        <>
          {ai}
          {own.map((sandbox) => sandbox && <OneOfSeveral key={sandbox.id} sandbox={sandbox} machine={machine} git={git} />)}
        </>
      )}
    </Section>
  )
}

/** The machine stays set up without this one, so nobody offers to sign out there. */
function OneOfSeveral({ sandbox, machine, git }: { sandbox: Sandbox; machine: Machine; git: GitConnection[] | undefined }) {
  const place = `${machine.name}, ${sandbox.name}`
  return (
    <div role="group" aria-label={sandbox.name}>
      <Divider my="sm" />
      <State title={sandbox.name} about="It has its own files, tools and sign-ins." sandbox={sandbox} machine={machine}>
        <Button
          size="xs"
          color="red"
          variant="light"
          aria-label={`Delete ${place}`}
          onClick={() => openForm(`Delete ${sandbox.name} on ${machine.name}?`, <GoesAway sandbox={sandbox} machine={machine} />)}
        >
          Delete
        </Button>
      </State>
      {git && <GitHub git={git} sandbox={sandbox} place={place} />}
      <OtherSignIns sandbox={sandbox} machine={machine} place={place} git={git} />
    </div>
  )
}

type StateProps = { title: string; about: string; sandbox: Sandbox | undefined; machine: Machine; children?: ReactNode }

function State({ title, about, sandbox, machine, children }: StateProps) {
  const stopped = sandbox?.state === "stopped" || sandbox?.state === "failed"
  const full = stopped && machine.personal.find(({ id }) => id === sandbox.id)?.full
  return (
    <Setting title={title} about={full ? `${about} It can't start now. ${full.reason}` : about}>
      {sandbox ? (
        <Group gap="sm">
          <div>
            <SandboxState sandbox={sandbox} offline={machine.state === "offline"} />
          </div>
          {stopped && <RunButton sandbox={sandbox} machine={machine} />}
          {children}
        </Group>
      ) : (
        <Loader size="xs" aria-label="Loading" />
      )}
    </Setting>
  )
}

/** People can have several, and add more under AI connections. */
function Chatgpt({ accounts, machine }: { accounts: ChatgptPlan[]; machine: Machine }) {
  const here = accounts.filter((plan) => worksOn(plan, machine))
  const elsewhere = machine.noAgents ? [] : notOn(accounts, machine)
  if (here.length + elsewhere.length === 0 && machine.noAgents) return null
  if (here.length + elsewhere.length === 0)
    return (
      <Setting
        title="ChatGPT plan"
        about="Your own plan, such as Plus or Pro. You sign in once for each computer, for all your machines there. You can skip this and do it later."
      >
        <Group gap="sm">
          <Text size="sm">Not signed in</Text>
          <SignIn to={`/ai/chatgpt?machine=${machine.id}&from=set-up`} name="ChatGPT" machine={machine} />
        </Group>
      </Setting>
    )
  return (
    <>
      {here.map((plan) => (
        <Setting key={plan.id} title={`ChatGPT plan: ${plan.name}`} about={onceFor(plan, machine)}>
          <Group gap="sm">
            <div style={{ maxWidth: 320, overflowWrap: "anywhere" }}>
              <AccountState plan={plan} />
            </div>
            {!plan.signedIn && !plan.signingOut && <SignIn to={signInAt(CHATGPT, plan.id, machine.id, [], "set-up")} name={plan.name} machine={machine} />}
          </Group>
        </Setting>
      ))}
      {elsewhere.map((plan) => (
        <Setting key={plan.id} title={`ChatGPT plan: ${plan.name}`} about={onlyAt(plan)}>
          <SignIn to={signInAt(CHATGPT, plan.id, machine.id, [], "set-up")} name={plan.name} machine={machine} />
        </Setting>
      ))}
    </>
  )
}

/** One connection serves all machines, and each sandbox may use it or not. */
function GitHub({ git, sandbox, place }: { git: GitConnection[]; sandbox: Sandbox; place: string }) {
  if (git.length === 0)
    return (
      <Setting
        title="GitHub"
        about="For your repositories there. You connect it once for all your machines. You can skip this and do it later."
      >
        <Button size="xs" component={Link} to="/git?from=set-up" aria-label={`Connect GitHub for ${place}`}>
          Connect GitHub
        </Button>
      </Setting>
    )
  return git.map((connection) => {
    const { id, account, signedIn, confirmed, sandboxes } = connection
    const name = nameOf(connection, git)
    const here = sandboxes.find((one) => one.id === sandbox.id)
    // A new sandbox is missing until the next answer.
    if (signedIn && confirmed && !here) return null
    return here && signedIn && confirmed ? (
      <Setting
        key={id}
        title={name}
        about={`Connected as ${account}. Any code in this sandbox can read and change ${whatItReaches(connection)}, while this is on.`}
      >
        <GitSwitch connection={id} sandbox={sandbox.id} allowed={here.allowed} label={`Use ${name} on ${place}`} />
      </Setting>
    ) : (
      <Setting
        key={id}
        title={name}
        about={
          account && confirmed
            ? "The login has ended, so your sandboxes can't use it right now. Connect it again."
            : "You haven't finished connecting it."
        }
      >
        <Button size="xs" component={Link} to="/git?from=set-up" aria-label={`Go on with ${name} for ${place}`}>
          Go on
        </Button>
      </Setting>
    )
  })
}

/** On the page of a machine: the person's plans that aren't signed in on its computer yet. Nothing if there are none. */
export function PlansToSignIn({ machine }: { machine: Machine }) {
  const plans = useApi<ClaudePlan[]>(CLAUDE_PLANS)
  const accounts = useApi<ChatgptPlan[]>(CHATGPT_PLANS)
  if (machine.noAgents) return null
  const all = [
    ...toSignIn(plans.data ?? [], machine).map((plan) => ({ plan, service: CLAUDE, kind: "Claude plan" })),
    ...toSignIn(accounts.data ?? [], machine).map((plan) => ({ plan, service: CHATGPT, kind: "ChatGPT plan" })),
  ]
  if (!all.length) return null
  return (
    <Section title="Sign in to your plans here" about="You sign in once on each computer. Until then, your agents on this machine can't use these.">
      {all.map(({ plan, service, kind }) => (
        <Setting key={plan.id} title={plan.name === service.firstName ? kind : `${kind}: ${plan.name}`} about={onlyAt(plan)}>
          <SignIn to={signInAt(service, plan.id, machine.id)} name={plan.name} machine={machine} />
        </Setting>
      ))}
    </Section>
  )
}

type Plan = ClaudePlan | ChatgptPlan
const worksOn = (plan: Plan, machine: Machine) => plan.machines.some(({ id }) => id === machine.id)

/** Those that the person is signed in to on other computers, but that have no login on that of this machine. */
const notOn = <One extends Plan>(all: One[], machine: Machine) =>
  plansOf(all).filter(({ logins }) => logins.some(({ signedIn }) => signedIn) && !logins.some((plan) => worksOn(plan, machine)))

/** Also those whose login on this computer ended, or was never finished. */
const toSignIn = <One extends Plan>(all: One[], machine: Machine) => [
  ...plansOf(all).filter(({ logins }) => logins.some((plan) => worksOn(plan, machine) && !plan.signedIn && !plan.signingOut)),
  ...notOn(all, machine),
]

function onlyAt({ logins }: PlanOf<Plan>) {
  const names = logins.filter(({ signedIn }) => signedIn).flatMap(({ machines }) => machines.map(({ name }) => name))
  return `Not signed in on this computer.${names.length ? ` Signed in on ${inList(names)}.` : ""}`
}

function onceFor(plan: Plan, machine: Machine) {
  const others = plan.machines.filter(({ id }) => id !== machine.id).map(({ name }) => name)
  return `Once for this computer.${others.length ? ` Also counts for: ${others.join(", ")}.` : ""} The login stays with your agents there, and not in your sandbox.`
}

/** People can have several, and add more under AI connections. */
const Claude = ({ name, about, children }: { name?: string; about: string; children: ReactNode }) => (
  <Setting title={name && name !== CLAUDE.firstName ? `Claude plan: ${name}` : "Claude plan"} about={about}>
    <Group gap="sm">{children}</Group>
  </Setting>
)

const SignIn = ({ to, name = "Claude", machine }: { to: string; name?: string; machine: Machine }) => (
  <Button size="xs" component={Link} to={to} aria-label={`Sign in to ${name} on ${machine.name}`}>
    Sign in
  </Button>
)
