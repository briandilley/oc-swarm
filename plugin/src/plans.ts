// Plans for several remote agents. A local agent only proposes one, and can take it back or end it.
// The person approves it, and then the server starts what they read. Nothing here can approve.

import { setTimeout as sleep } from "node:timers/promises"

import { load } from "./account.ts"
import { all, ask, marked, nameOf, reach, SIGN_IN, stateOf } from "./remote.ts"
import { localRepository, webAddress } from "./repository.ts"
import {
  aiConnections,
  type Choice,
  endPlan,
  type Machine,
  machines,
  models,
  type NewPlan,
  type Plan,
  plan as planWith,
  type PlanTask,
  Problem,
  proposePlan,
  type Session,
  whereIs,
} from "./server.ts"
import { inLine, visible } from "./text.ts"

/** The server's limits, which it checks itself. */
const MOST_AGENTS = 8
const MOST_HOURS = 24
const MOST_MESSAGES = 200
/** How long one call may wait, in seconds, and how often it looks, in milliseconds. */
const LONGEST_WAIT = 600
const OFTEN = 2_000
const MOST_LISTED = 30

/** The chat that a tool was used in. */
export type Around = {
  /** Its ID. Subagents are part of the chat that they work for. */
  chat: string
  /** Where it works on this computer. */
  folder: string
  signal: AbortSignal
  /** An ID for something to send, which is the same if the agent has to send it again. */
  idFor: (what: unknown) => Promise<string>
}
type Input = Record<string, unknown>
/** What the agent hears, and the sessions that its person approved with the plan. */
type Told = { text: string; sessions?: string[] }
type PlanTool = {
  name: string
  description: string
  properties: Record<string, object>
  required: string[]
  run: (input: Input, around: Around) => Promise<Told>
}

const PLAN = { type: "string", description: "The id of the plan" }

export const PLAN_TOOLS: PlanTool[] = [
  {
    name: "remote_plan",
    description:
      "Proposes a plan for several remote agents that work side by side on the person's machines. This starts nothing: the " +
      "person reads the whole plan and approves or refuses it. Then the server starts exactly what it says. Each agent gets " +
      "only its own prompt, and can't see this chat or local files. Agents of a plan can't use tools that the person shares " +
      "from their devices yet, so don't promise that. They can write short messages to each other. Use this when parts of the work can happen at the same time, and remote_start for one agent.",
    properties: {
      tasks: {
        type: "array",
        minItems: 1,
        maxItems: MOST_AGENTS,
        description: "One for each agent",
        items: {
          type: "object",
          properties: {
            title: { type: "string", description: "A short name that tells it apart. The other agents see it too." },
            prompt: {
              type: "string",
              description:
                "Everything that the agent has to know. The person reads all of it, so be brief. If it needs something from " +
                "another agent, name that one by its title and say what to wait for.",
            },
            machine: { type: "string", description: "The machine's name" },
            own_sandbox: {
              type: "boolean",
              description:
                "Gives it a new, empty sandbox. Without this, it works in the person's usual one on that machine, next to other agents.",
            },
            connection: { type: "string", description: "The name of the AI connection. Can be left out if there is only one." },
            model: { type: "string", description: "The model. Without it, the one that was used last with this AI connection." },
            repository: { type: "string", description: "The https address of a Git repository to start with. Only what is pushed is there." },
            branch: { type: "string", description: "Its branch. Without it, the usual one." },
          },
          required: ["title", "prompt", "machine"],
          additionalProperties: false,
        },
      },
      hours: { type: "integer", minimum: 1, maximum: MOST_HOURS, description: "How long the plan may run. Usually 4." },
      messages: {
        type: "integer",
        minimum: 0,
        maximum: MOST_MESSAGES,
        description: "How many messages its agents and you may send in total. Usually 30.",
      },
      plan: { type: "string", description: "The id of a plan that still waits for approval, to replace all of what it says" },
    },
    required: ["tasks"],
    run: propose,
  },
  {
    name: "remote_plan_read",
    description:
      "Says whether the person approved a plan of this chat, and what each of its agents does right now. Use remote_read for " +
      "what an agent did.",
    properties: {
      plan: PLAN,
      wait: {
        type: "integer",
        description: `Waits up to this many seconds until no agent of the plan is at work any more, at most ${LONGEST_WAIT}`,
      },
    },
    required: ["plan"],
    run: read,
  },
  {
    name: "remote_plan_end",
    description:
      "Ends a plan of this chat and stops all of its agents, or takes it back if the person hasn't approved it yet. Their " +
      "sessions stay. Only the person can continue them after that.",
    properties: { plan: PLAN },
    required: ["plan"],
    run: end,
  },
]

async function propose(input: Input, { chat, folder, signal, idFor }: Around): Promise<Told> {
  const given = Array.isArray(input.tasks) ? (input.tasks as Input[]) : []
  if (!given.length || given.length > MOST_AGENTS) throw new Problem(`A plan has 1 to ${MOST_AGENTS} agents.`)
  const [hours, messages] = [whole(input.hours, "hours"), whole(input.messages, "messages")]
  const changes = words(input.plan)
  if (changes) await ofChat(changes, chat)
  const [where, connections, known] = await Promise.all([reach(machines), reach(aiConnections), all()])
  const tasks: NewPlan["tasks"] = []
  // One after the other, so that the first mistake is always the same.
  for (const one of given) tasks.push(await taskOf(one, where, connections, known))
  const what = {
    ...(changes && { delegationId: changes }),
    chat,
    ...(hours !== undefined && { hours }),
    ...(messages !== undefined && { messages }),
    tasks,
  }
  const id = await idFor(what)
  signal.throwIfAborted()
  const { id: plan, version } = await ask((access) => proposePlan(access, { ...what, id })).catch((error) => {
    throw notThere(error, !changes)
  })
  const link = await linkTo(plan)
  const lines = [
    `The plan for ${count(tasks.length, "agent")} waits for the person's approval. Its id is ${plan}, version ${version}. Nothing started yet.`,
    `They read and approve it with /swarm-plan in OpenCode's terminal, or at ${link}. Give them that link.`,
    "Then use remote_plan_read with wait.",
  ]
  const missing = await notPushed(folder, tasks, signal)
  if (missing) lines.push(missing)
  return { text: lines.join("\n") }
}

/** Finds what a task names. The server checks all of it again. */
async function taskOf(one: Input, where: Machine[], connections: Choice[], known: Session[]) {
  const [title, brief] = [words(one.title), words(one.prompt)]
  if (!title || !brief) throw new Problem("Give each agent a title and a prompt.")
  const wrong = (problem: string) => new Problem(`${nameOf(title)}: ${problem}`)
  const machine = named(where, words(one.machine), "machine", wrong)
  const [personal] = machine.personal
  if (!one.own_sandbox && !personal)
    throw wrong(`The person has no sandbox on ${nameOf(machine.name)} yet. Use own_sandbox, or have them set it up with /swarm-new.`)
  const usable = connections.filter((connection) => !connection.machines || connection.machines.includes(machine.id))
  const connection = named(usable, words(one.connection), "AI connection", wrong)
  const model = words(one.model) || known.find(({ aiConnectionId }) => aiConnectionId === connection.id)?.model
  if (!model) {
    const names = (await reach((access) => models(access, connection.id))).map(({ id }) => id)
    throw wrong(`Name a model. This AI connection has: ${names.slice(0, MOST_LISTED).map(inLine).join(", ") || "none that it lists"}.`)
  }
  const address = words(one.repository)
  const repository = address ? webAddress(address) : undefined
  if (repository && "problem" in repository) throw wrong(`Its repository can't be used, because the address ${repository.problem}.`)
  if (!repository && words(one.branch)) throw wrong("A branch needs a repository.")
  return {
    title,
    brief,
    machineId: machine.id,
    ...(!one.own_sandbox && personal && { sandboxId: personal.id }),
    aiConnectionId: connection.id,
    model,
    ...(repository && { repository: repository.address, branch: words(one.branch) }),
  }
}

/** The one with a name, or the only one. */
function named<T extends { id: string; name: string }>(all: T[], name: string, what: string, wrong: (problem: string) => Problem): T {
  const [only, ...more] = name ? all.filter((one) => one.name.toLowerCase() === name.toLowerCase()) : all
  if (only && !more.length) return only
  if (!all.length) throw wrong(`There is no ${what} that can be used. The person can add one on the swarm's web page.`)
  const names = all.slice(0, MOST_LISTED).map((one) => nameOf(one.name)).join(", ")
  throw wrong(`${more.length && name ? "Several have that name" : `Choose the ${what} by its name`}: ${names}.`)
}

/** What the agents won't see of the repository that the person works in, if they start from it. */
async function notPushed(folder: string, tasks: NewPlan["tasks"], signal: AbortSignal) {
  const plain = (address = "") => address.toLowerCase().replace(/(\.git)?\/*$/, "")
  const here = await localRepository(folder, signal)
  const address = here?.repository?.address
  if (!address || !here.missing.length || !tasks.some((task) => task.repository && plain(task.repository) === plain(address))) return
  return (
    `The agents won't get this from the folder on this computer:\n${here.missing.map((one) => `- ${inLine(one)}`).join("\n")}\n` +
    "Tell the person, because the plan doesn't show it."
  )
}

async function read(input: Input, { chat, signal }: Around): Promise<Told> {
  const id = words(input.plan)
  const until = Date.now() + Math.min(Math.max(Number(input.wait) || 0, 0), LONGEST_WAIT) * 1000
  let plan = await ofChat(id, chat)
  while (isAtWork(plan) && Date.now() < until) {
    await sleep(Math.min(OFTEN, Math.max(until - Date.now(), 0)), undefined, { signal })
    try {
      plan = await ofChat(id, chat)
    } catch (error) {
      // A short interruption. The agents go on meanwhile.
      if (!(error instanceof Problem) || !error.passes || Date.now() >= until) throw error
    }
  }
  return { text: marked(inWords(plan)), sessions: plan.tasks.flatMap(({ session }) => (session ? [session.id] : [])) }
}

async function end(input: Input, { chat }: Around): Promise<Told> {
  const { id, approvedAt, endedAt } = await ofChat(words(input.plan), chat)
  if (endedAt) return { text: "This plan has ended already." }
  // Whoever approves it at the same moment is stopped too.
  await ask((access) => endPlan(access, id, { byAgent: true }))
  return { text: approvedAt ? "The plan has ended, and its agents are stopping." : "The plan was taken back. Nothing started." }
}

/** A plan that this chat proposed. Any other is the same as one that doesn't exist. */
async function ofChat(id: string, chat: string): Promise<Plan> {
  const missing = new Problem("This chat has no such plan. Use the id that remote_plan gave you.", 404)
  if (!/^[0-9a-f-]{36}$/.test(id)) throw missing
  const plan = await reach((access) => planWith(access, id)).catch((error) => {
    throw error instanceof Problem && error.status === 404 ? missing : error
  })
  if (plan.chat !== chat) throw missing
  return plan
}

/** Servers from before plans don't know the address. */
const notThere = (error: unknown, isNew: boolean) =>
  isNew && error instanceof Problem && (error.status === 404 || error.status === 405)
    ? new Problem("The swarm's server doesn't have plans for several agents yet. Its administrator has to update it first.", error.status)
    : error

/** The page where the person reads it. */
async function linkTo(plan: string) {
  const account = await load()
  if (!account) throw new Problem(SIGN_IN, 401)
  return `${whereIs(account).server}/plans/${encodeURIComponent(plan)}`
}

/** Whether something may still happen without the person. Before the approval, that is what everyone waits for. */
export const isAtWork = ({ endedAt, approvedAt, tasks }: Plan) => !endedAt && (!approvedAt || tasks.some(isBusy))

function isBusy({ state, session }: PlanTask) {
  if (state !== "started") return state === "waiting"
  if (!session || session.endedBecause || session.problem || session.offline) return false
  return session.stopping || !["idle", "asking", "notCloned"].includes(session.state)
}

const ENDED: Record<string, string> = {
  refused: "The person refused it, so nothing started. Ask them what to change before you propose another one.",
  expired: "Nobody approved it for a day, so nothing started.",
  owner: "The person ended it.",
  agent: "The agent in the local chat ended it.",
  time: "Its time was over.",
  restored: "The server was restored from a backup, which ends all plans.",
}

/** A plan and what its agents do right now, for a local agent. */
export function inWords(plan: Plan): string {
  const { id, version, approvedAt, endedAt, endedBecause, endsAt, messages, messagesSent, tasks } = plan
  const state = endedAt
    ? `It has ended. ${ENDED[endedBecause ?? ""] ?? ""}`.trim()
    : approvedAt
      ? `The person approved it. It runs until ${endsAt}, and ${Math.max(messages - messagesSent, 0)} of ${messages} messages are left.`
      : "It waits for the person's approval, and nothing started yet."
  return [`Plan ${id}, version ${version}, for ${count(tasks.length, "agent")}. ${state}`, ...tasks.map(aboutTask)].join("\n")
}

function aboutTask({ title, machineName, state, problem, session }: PlanTask, index: number) {
  const name = `${index + 1}. ${nameOf(title)} on ${nameOf(machineName)}`
  if (session) return `${name}, session ${session.id}: ${visible(stateOf(session))}`
  const now = { waiting: "It hasn't started.", failed: "It can't start.", started: "Its session was deleted." }[state]
  return `${name}: ${[now, visible(problem)].filter(Boolean).join(" ")}`
}

const words = (value: unknown) => (typeof value === "string" ? value.trim() : "")
const count = (amount: number, what: string) => `${amount} ${what}${amount === 1 ? "" : "s"}`

function whole(value: unknown, what: string) {
  if (value === undefined || value === null) return
  if (!Number.isInteger(value)) throw new Problem(`Give the ${what} as a whole number.`)
  return value as number
}
