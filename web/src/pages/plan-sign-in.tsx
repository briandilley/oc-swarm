// What signing in to a Claude plan and to a ChatGPT account have in common: on which computers, one after
// the other. The address keeps what the person chose, and the server knows what is done. So a reload,
// another device or another day all go on at the same point.

import { Alert, Button, Checkbox, Group, List, Stack, Text, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { type ReactNode, type RefObject, useRef, useState } from "react"
import { Link, Navigate, useLocation, useNavigate, useParams, useSearchParams } from "react-router"

import { type Computer, computersOf, inList, type Login, loginOn, type PlanOf, plansOf } from "../../../plugin/src/computers"
import { type Bot, CHATGPT_PLANS, CLAUDE_PLANS, client, type Machine, Problem, request, useApi, useChange } from "../api"
import { Empty, Loaded, NameForm, openForm, Page } from "../parts"

/** Where the person came from, and goes back to. In the address, so that a reload keeps it. */
export function useWayBack() {
  const [address] = useSearchParams()
  const { bot } = useParams()
  if (bot) return { to: `/bots/${bot}`, label: "Your bot", also: "" }
  return address.get("from") === "set-up"
    ? { to: "/set-up", label: "Set up your machines", also: "?from=set-up" }
    : { to: "/ai", label: "AI connections", also: "" }
}

export type Service = {
  is: "claude" | "chatgpt"
  /** Whose bot has these plans, if they aren't the person's own. */
  bot?: string
  title: string
  about: string
  /** Where the server has these plans, and where it lists them. */
  path: string
  list: string
  /** The page of one of them, without its ID. */
  page: string
  /** What the first one is called, unless the person chooses another name. */
  firstName: string
  /** What the name is for. */
  aboutName: string
  /** Who can use them. */
  agents: string
}

export const CLAUDE: Service = {
  is: "claude",
  title: "Sign in to Claude",
  about: "So that your agents can use your own Claude plan.",
  path: "/claude-plans",
  list: CLAUDE_PLANS,
  page: "/ai/claude",
  firstName: "Your Claude plan",
  aboutName: "To tell your plans apart. Only you see it.",
  agents: "Your agents",
}

export const CHATGPT: Service = {
  is: "chatgpt",
  title: "Sign in to ChatGPT",
  about: "So that your agents can use your own ChatGPT plan.",
  path: "/chatgpt-plans",
  list: CHATGPT_PLANS,
  page: "/ai/chatgpt",
  firstName: "ChatGPT",
  aboutName: "To tell your accounts apart. Only you see it.",
  agents: "Your agents",
}

/** The same for a bot. Its owner signs in once more, because only its own agent daemon has that login. */
export const ofBot = (service: Service, bot: string): Service => ({
  ...service,
  bot,
  about: `So that your bot can use your own ${service.is === "claude" ? "Claude" : "ChatGPT"} plan, while only you may talk to it.`,
  path: `/bots/${bot}${service.path}`,
  list: `/bots/${bot}${service.list}`,
  page: service.page.replace("/ai", `/bots/${bot}`),
  agents: "The agents of your bot",
})

/** Whose plans a page is about. The address says it. */
export function useWhose(service: Service) {
  const { bot } = useParams()
  return bot ? ofBot(service, bot) : service
}

/** The page for signing in to a plan on the computer of one of the person's machines. `all` names one on each
 * computer that they chose, in the order in which they sign in. */
export const signInAt = ({ page }: Pick<Service, "page">, plan: string, machine: string | undefined, all: string[] = [], from?: string | null) => {
  const parts = [...(machine ? [["machine", machine]] : []), ...all.map((one) => ["also", one]), ...(from ? [["from", from]] : [])]
  return `${page}/${encodeURIComponent(plan)}${parts.length ? `?${new URLSearchParams(parts)}` : ""}`
}

/** Has the person choose their computers, if they have several, and a name. */
export function ChooseComputers({ service }: { service: Service }) {
  const machines = useApi<Machine[]>("/machines")
  const plans = useApi<Login[]>(service.list)
  const bot = useApi<Bot>(service.bot && `/bots/${service.bot}`)
  // A bot only works on the one that it has.
  const fits = ({ id }: Machine) => !service.bot || id === bot.data?.machineId
  const choose = (machines: Machine[], plans: Login[]) => <Choose machines={machines.filter(fits)} plans={plans} service={service} />
  return (
    <Loaded query={machines}>
      {(machines) => (
        <Loaded query={plans}>{(plans) => (service.bot ? <Loaded query={bot}>{() => choose(machines, plans)}</Loaded> : choose(machines, plans))}</Loaded>
      )}
    </Loaded>
  )
}

const whyNot = ({ state, noAgents }: Machine) =>
  state === "offline" ? "Offline. You can sign in once it's back." : (noAgents ?? undefined)

/** Any machine there that can be used leads to its computer. */
const leadsTo = ({ machines }: Computer<Machine>) => machines.find((one) => !whyNot(one))
const has = (computer: Computer<Machine>, machine: string) => computer.machines.some(({ id }) => id === machine)

function Choose({ service, machines, plans }: { service: Service; machines: Machine[]; plans: Login[] }) {
  const navigate = useNavigate()
  const [parameters] = useSearchParams()
  const [name, setName] = useState(plans.length ? "" : service.firstName)
  const computers = computersOf(machines).map((computer) => {
    // They can have several plans on the same computer.
    const there = plans.filter((plan) => plan.machines.some(({ id }) => has(computer, id))).map(({ name }) => name)
    const machine = leadsTo(computer)
    return { ...computer, machine, why: machine ? undefined : whyNot(computer.machines[0]!), has: inList(there) }
  })
  /** Whoever comes from one machine means that. Otherwise all, except where they have a plan already. */
  const [picked, setPicked] = useState(() => {
    const wanted = parameters.get("machine")
    const isMeant = (one: (typeof computers)[0]) => (wanted ? has(one, wanted) : !one.has || computers.length === 1)
    return computers.filter((one) => one.machine && isMeant(one)).map(({ id }) => id)
  })
  const chosen = computers.filter(({ id, machine }) => machine && picked.includes(id)).map(({ machine }) => machine!.id)
  const start = useChange(() => request<{ id: string }>("POST", service.path, { machineId: chosen[0], name }), {
    done: ({ id }) => navigate(signInAt(service, id, chosen[0], chosen.length > 1 ? chosen : [], parameters.get("from")), { replace: true, state: { isNew: true } }),
  })
  const [first, ...others] = computers
  if (!first) return <Empty>{service.bot ? "Choose a machine for the bot first." : "You don't have access to any machines yet."}</Empty>
  return (
    <Stack
      align="flex-start"
      component="form"
      onSubmit={(event) => {
        event.preventDefault()
        start.mutate()
      }}
    >
      {others.length > 0 ? (
        <Checkbox.Group
          label="Where do you want to use it?"
          description="You sign in once on each computer, one after the other. It counts for all your machines and sandboxes there, also later ones. You can stop at any point and go on later."
          value={picked}
          onChange={setPicked}
        >
          <Stack gap="xs" mt="xs">
            {computers.map(({ id, name, why, has }) => (
              <Checkbox key={id} value={id} label={name} description={why ?? (has && `Already has ${has}.`)} disabled={Boolean(why)} style={{ overflowWrap: "anywhere" }} />
            ))}
          </Stack>
        </Checkbox.Group>
      ) : first.why ? (
        <Alert color="yellow" role="status" title={`You can't sign in on ${first.name} now`}>
          {first.why}
        </Alert>
      ) : (
        <Text style={{ overflowWrap: "anywhere" }}>
          {service.bot ? "Your bot works on " : first.machines.length > 1 ? "This counts for all your machines on this computer: " : "This counts for "}
          <b>{first.name}</b>.{!service.bot && " Also for every sandbox there, and for those that you make later."}
          {first.has && ` ${service.bot ? "It" : "You"} already ${service.bot ? "has" : "have"} ${first.has} there.`}
        </Text>
      )}
      <TextInput
        label="Name"
        description={service.aboutName}
        placeholder="Work"
        value={name}
        onChange={(event) => setName(event.currentTarget.value)}
        maxLength={60}
        autoComplete="off"
      />
      <Button type="submit" disabled={!chosen.length || !name.trim()} loading={start.isPending}>
        Continue
      </Button>
    </Stack>
  )
}

type Next<One> = { machine: string; where: string; login: One | undefined }

/** Signing in to a plan on one computer. */
export type Step<One> = {
  service: Service
  id: string
  /** Missing once nothing is left of it. */
  plan: PlanOf<One> | undefined
  /** What it has on this computer. */
  login: One | undefined
  /** One of the person's machines there, and what they call the computer. */
  machine: string | undefined
  where: string
  /** Where they are signed in to it already, and whether nobody can ask there now. */
  others: { where: string; offline: boolean } | undefined
  /** The next one that they chose and that can be used. */
  next: Next<One> | undefined
  /** One that they could do too, if they came for a single computer. Nothing begins there by itself. */
  offer: Next<One> | undefined
  /** Such as "Work is signed in on 1 of 2 computers". Nothing with only one. */
  summary: string
  /** The computer that gets ready while the person still signs in on this one. */
  ahead: RefObject<{ machine: string; asked: Promise<unknown> } | null>
}

/** The page of one plan. People can leave and come back at any point, also in another browser. */
export function SignInPage<One extends Login>({ service, children }: { service: Service; children: (step: Step<One>) => ReactNode }) {
  const id = useParams().id ?? ""
  const back = useWayBack()
  const machines = useApi<Machine[]>("/machines", 5)
  const logins = useApi<One[]>(service.list, 2)
  const [address] = useSearchParams()
  const kept = useKept()
  const ahead: Step<One>["ahead"] = useRef(null)
  return (
    <Loaded query={machines}>
      {(machines) => (
        <Loaded query={logins}>
          {(logins) => {
            const computers = computersOf(machines)
            const plan = plansOf(logins).find((one) => one.id === id)
            const [only, ...more] = plan?.logins ?? []
            const wanted = address.get("machine") ?? undefined
            // The plugin from before names no computer, and then there usually is only one.
            const isOpen = !more.length && (!only?.signedIn || computers.length < 2)
            const itsMachine = only?.machines[0]?.id
            if (!wanted && isOpen && itsMachine)
              return <Navigate replace state={kept} to={signInAt(service, id, itsMachine, address.getAll("also"), address.get("from"))} />
            const login = wanted ? loginOn(logins, id, wanted) : isOpen ? only : undefined
            const computer = computers.find((one) => wanted && has(one, wanted))
            const chosen = address.getAll("also").flatMap((machine) => computers.find((one) => has(one, machine)) ?? [])
            const loginAt = (one: Computer<Machine>) => plan?.logins.find(({ machines }) => machines.some(({ id }) => has(one, id)))
            const where = computer?.name ?? inList(login?.machines.map(({ name }) => name) ?? [])
            const title = plan && [plan.name, where].filter(Boolean).join(", on ")
            const signedIn = computers.filter((one) => one !== computer && loginAt(one)?.signedIn)
            const firstOf = (all: Computer<Machine>[]) => {
              const one = all.find((one) => one !== computer && !loginAt(one)?.signedIn && leadsTo(one))
              return one && { machine: leadsTo(one)!.id, where: one.name, login: loginAt(one) }
            }
            const left = computers.filter((one) => !loginAt(one)?.signedIn)
            const step: Step<One> = {
              ...{ service, id, plan, login, where, ahead },
              machine: wanted,
              others: signedIn.length ? { where: inList(signedIn.map(({ name }) => name)), offline: signedIn.every((one) => !leadsTo(one)) } : undefined,
              next: firstOf(chosen),
              // A bot only needs it where it works.
              offer: chosen.length || service.bot ? undefined : firstOf(computers),
              summary: !plan || computers.length < 2 || service.bot ? "" : summaryOf(plan.name, computers.length, left.map(({ name }) => name)),
            }
            return (
              <Page title={service.title} up={[back]} about={title || service.about}>
                {plan && !wanted && !login ? (
                  <Where service={service} plan={plan} computers={computers} from={address.get("from")} />
                ) : (
                  <>
                    {chosen.length > 1 && plan && (
                      <List type="ordered" size="sm" style={{ overflowWrap: "anywhere" }}>
                        {chosen.map((one) => (
                          <List.Item key={one.id} fw={one === computer ? 600 : undefined}>
                            {one.name}: {loginAt(one)?.signedIn ? "Signed in" : one === computer ? "Now" : leadsTo(one) ? "Not signed in" : "Offline"}
                          </List.Item>
                        ))}
                      </List>
                    )}
                    {children(step)}
                  </>
                )}
              </Page>
            )
          }}
        </Loaded>
      )}
    </Loaded>
  )
}

const summaryOf = (name: string, all: number, left: string[]) =>
  left.length
    ? `${name} is signed in on ${all - left.length} of ${all} computers. You can sign in on ${inList(left)} at any time under AI connections.`
    : `${name} is signed in on all your computers.`

/** For links from before a plan could have a login on several computers. */
function Where({ service, plan, computers, from }: { service: Service; plan: PlanOf<Login>; computers: Computer<Machine>[]; from: string | null }) {
  const open = computers.filter((one) => !plan.logins.some(({ signedIn, machines }) => signedIn && machines.some(({ id }) => has(one, id))))
  const back = useWayBack()
  return (
    <Stack align="flex-start">
      <Text>{open.length ? "On which computer do you want to sign in?" : `${plan.name} is signed in on all your computers.`}</Text>
      {open.map((one) => {
        const machine = leadsTo(one)
        return machine ? (
          <Button key={one.id} variant="default" component={Link} to={signInAt(service, plan.id, machine.id, [], from)}>
            {one.name}
          </Button>
        ) : (
          <Text key={one.id} size="sm" c="dimmed">
            {one.name}: {whyNot(one.machines[0]!)}
          </Text>
        )
      })}
      {!open.length && (
        <Button component={Link} to={back.to}>
          Back to {back.label}
        </Button>
      )}
    </Stack>
  )
}

/** What the browser keeps with the page, also through a reload. */
type Kept = {
  /** Nobody ever signed in to it there, so nothing of it is needed if they change their mind. On another device,
   * they can remove it from the list. */
  isNew?: boolean
  /** Why getting ready there didn't work. */
  problem?: string
}
export const useKept = () => (useLocation().state as Kept | null) ?? {}

type There<One> = {
  machine: string
  login: One | undefined
  /** Gives up what began on the computer before it. */
  leave?: () => Promise<unknown>
}

/** Goes to a computer and gets it ready. If that doesn't work, the page there says why. */
export function useGoOn<One extends Login>({ service, id, others }: Step<One>) {
  const navigate = useNavigate()
  const [address] = useSearchParams()
  return useChange(async ({ machine, login, leave }: There<One>) => {
    const page = window.location.pathname
    const kept: Kept = await request("POST", `${service.path}/${id}/start`, { machineId: machine }).then(
      () => ({ isNew: !login }),
      (error: Error) => ({ problem: error.message }),
    )
    // Only now, because a plan goes away with the last that there is of it.
    if (!kept.problem || others) await leave?.()
    // They went to another page meanwhile.
    if (window.location.pathname !== page) return
    navigate(signInAt(service, id, machine, address.getAll("also"), address.get("from")), { replace: true, state: kept })
  })
}

/** Which login a request means. */
export const on = (machine: string | undefined) => (machine ? `?${new URLSearchParams({ machineId: machine })}` : "")

/** Gives up a login where nobody ever signed in. The server keeps it if somebody did meanwhile, such as on a phone. */
export const forget = ({ path }: Service, id: string, machine: string | undefined) =>
  request("DELETE", `${path}/${id}?${new URLSearchParams({ ...(machine && { machineId: machine }), ifUnused: "true" })}`)

/** Has the next computer get ready already, for what takes minutes. */
export function getNextReady<One extends Login>({ service, id, next, ahead }: Step<One>) {
  if (!next || next.login || ahead.current?.machine === next.machine) return
  const asked = request("POST", `${service.path}/${id}/start`, { machineId: next.machine }).then(
    () => client.invalidateQueries(),
    // Its own page says why.
    () => {},
  )
  ahead.current = { machine: next.machine, asked }
}

/** The next one can be ready already, or just begin with that, and nobody needs it then. */
const forgetNext = async <One extends Login>({ service, id, next, ahead }: Step<One>) => {
  const began = next && ahead.current?.machine === next.machine
  if (began) await ahead.current?.asked
  if (!next || !(next.login || began)) return
  await forget(service, id, next.machine).catch((error) => {
    // It never began, or went along with the plan.
    if (!(error instanceof Problem && error.status === 404)) throw error
  })
}

/** What people can do instead of signing in on this computer. What is done on others stays. `wait` is for as long
 * as a request goes that would lead them back. */
export function Instead<One extends Login>({ step, cancel, wait }: { step: Step<One>; cancel: () => Promise<unknown>; wait?: boolean }) {
  const navigate = useNavigate()
  const back = useWayBack()
  const goOn = useGoOn(step)
  const { next } = step
  const stop = useChange(() => Promise.all([cancel(), forgetNext(step)]), { done: () => navigate(back.to) })
  return (
    <>
      {next && (
        <Button variant="default" disabled={wait || stop.isPending} loading={goOn.isPending} onClick={() => goOn.mutate({ ...next, leave: cancel })}>
          Skip this computer
        </Button>
      )}
      <Button variant="default" disabled={wait || goOn.isPending} loading={stop.isPending} onClick={() => stop.mutate()}>
        Cancel
      </Button>
    </>
  )
}

/** Why the page can't be sure that it is the same account, before the person signs in. */
export function SameAsThere<One extends Login>({ step, check }: { step: Step<One>; check: (there: NonNullable<Step<One>["others"]>) => string }) {
  return step.others ? (
    <Text size="sm" style={{ overflowWrap: "anywhere" }}>
      {check(step.others)}
    </Text>
  ) : null
}

export type Answer = "same" | { name: string }

type Question<One> = {
  step: Step<One>
  question: string
  answered: (answer: Answer) => void
  signedOut?: () => void
}

/** Only the person knows whether this is the account that they use for this plan elsewhere. */
export function IsItTheSame<One extends Login>({ step, question, answered, signedOut }: Question<One>) {
  const { service, id, plan, machine } = step
  const isSame = useChange(() => request("POST", `${service.path}/${id}/same${on(machine)}`), { done: () => answered("same") })
  const signOut = useChange(async () => {
    await request("DELETE", `${service.path}/${id}${on(machine)}`)
    await client.invalidateQueries()
    signedOut?.()
  })
  const separate = () =>
    openForm(
      "Make it an account of its own",
      <NameForm
        label="Name"
        button="Save"
        description={`Only what uses it on this computer goes on with it. ${plan?.name} stays as it is elsewhere.`}
        save={async (name) => {
          await request("POST", `${service.path}/${id}/own${on(machine)}`, { name })
          answered({ name })
          modals.closeAll()
          await client.invalidateQueries()
        }}
      />,
    )
  return (
    <Stack align="flex-start">
      <Alert color="yellow" role="status" title="Is it the same account?" style={{ overflowWrap: "anywhere" }}>
        {question}
      </Alert>
      <Group>
        <Button loading={isSame.isPending} onClick={() => isSame.mutate()}>
          Yes
        </Button>
        <Button variant="default" loading={signOut.isPending} onClick={() => signOut.mutate()}>
          No, sign out here
        </Button>
        <Button variant="default" onClick={separate}>
          Make it an account of its own
        </Button>
      </Group>
    </Stack>
  )
}

/** The end on one computer, and the way to the next one. */
export function Done<One extends Login>({ step, text, children }: { step: Step<One>; text: string; children?: ReactNode }) {
  const navigate = useNavigate()
  const back = useWayBack()
  const goOn = useGoOn(step)
  const { plan, next, offer, summary } = step
  const later = useChange(() => forgetNext(step), { done: () => navigate(back.to) })
  return (
    <Stack align="flex-start">
      <Alert color="green" role="status" title="Signed in" style={{ overflowWrap: "anywhere" }}>
        {text}
        {plan && !next && summary && ` ${summary}`}
      </Alert>
      <Group>
        {plan && next ? (
          <>
            <Button disabled={later.isPending} loading={goOn.isPending} onClick={() => goOn.mutate(next)}>
              Go on with {next.where}
            </Button>
            <Button variant="default" disabled={goOn.isPending} loading={later.isPending} onClick={() => later.mutate()}>
              Finish later
            </Button>
          </>
        ) : (
          <>
            <Button component={Link} to={back.to}>
              Back to {back.label}
            </Button>
            {plan && offer && (
              <Button variant="default" loading={goOn.isPending} onClick={() => goOn.mutate(offer)}>
                Go on with {offer.where}
              </Button>
            )}
          </>
        )}
        {children}
      </Group>
    </Stack>
  )
}

export const Over = ({ service }: { service: Service }) => (
  <Stack align="flex-start">
    This sign-in is over, and nothing of it is left.
    <Button component={Link} to={service.page + useWayBack().also}>
      Start again
    </Button>
  </Stack>
)
