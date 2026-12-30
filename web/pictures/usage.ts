// What Alex's agents and those of the others used in the last weeks. All pages add up the same work, as the real server
// does, so that their numbers fit together.

import { tokensOf, type Used } from "../../plugin/src/used.ts"
import type { OwnRow, OwnSums, OwnUsage, PersonUsage, UsageDay, UsageTotals } from "../src/api.ts"
import { ago, id } from "./data.ts"

type Model = {
  service: string
  connection: string
  model: string
  /** How a million tokens are divided. */
  each: Pick<Used, "input" | "output" | "reasoning" | "cacheRead" | "cacheWrite">
  /** In dollars for a million tokens. Reasoning costs as much as output. Plans and shared models have none. */
  price?: { input: number; output: number; cacheRead: number; cacheWrite: number }
}
const KEY: Model = {
  service: "anthropic",
  connection: "Work key",
  model: "claude-sonnet-5-6",
  each: { input: 61_000, output: 13_000, reasoning: 5_000, cacheRead: 868_000, cacheWrite: 53_000 },
  price: { input: 2, output: 10, cacheRead: 0.1, cacheWrite: 2.5 },
}
const CLAUDE: Model = {
  service: "claude-plan",
  connection: "Claude Max",
  model: "opus",
  each: { input: 9_000, output: 16_000, reasoning: 0, cacheRead: 914_000, cacheWrite: 61_000 },
}
const CHATGPT: Model = {
  service: "chatgpt-plan",
  connection: "ChatGPT",
  model: "gpt-6.2-sol",
  each: { input: 118_000, output: 11_000, reasoning: 9_000, cacheRead: 862_000, cacheWrite: 0 },
}
const LOCAL: Model = {
  service: "shared",
  connection: "Shared local models",
  model: "Qwen3 Coder 30B",
  each: { input: 979_000, output: 21_000, reasoning: 0, cacheRead: 0, cacheWrite: 0 },
}

const GREENHOUSE = "https://github.com/alex/greenhouse"
const RECIPES = "https://github.com/alex/recipes"
const TOWER = { machine: "Linux tower", host: "Tower" }
const VMS = { machine: "Test VMs", host: "Tower" }
const GARAGE = { machine: "Garage server", host: "Garage" }
const session = (number: number, title: string, repository: string, at: { machine: string; host: string }) => ({ id: id(number), title, repository, ...at })
const CHARTS = session(101, "Move the charts to a new library", GREENHOUSE, TOWER)
const SENSORS = session(102, "Read sensors over Bluetooth", GREENHOUSE, GARAGE)
const SEARCH = session(103, "Search recipes by ingredient", RECIPES, TOWER)
const UPGRADE = session(104, "Try the next version of PostgreSQL", GREENHOUSE, VMS)
const PHOTOS = session(105, "Make photos of recipes smaller", RECIPES, GARAGE)
const REVIEW = session(106, "Review Riley's cold warnings", GREENHOUSE, TOWER)

/** How many days ago, in which session, with what, how many million tokens, and how many minutes that took. Nothing is from
 * today or from 30 days ago. People also see today, and administrators see one day more at the other end instead, so
 * their totals would differ. */
const WORK: [day: number, session: typeof CHARTS, model: Model, millions: number, minutes: number][] = [
  [1, REVIEW, CLAUDE, 3.1, 34],
  [2, PHOTOS, LOCAL, 1.4, 41],
  [4, REVIEW, CLAUDE, 1.9, 22],
  [5, REVIEW, KEY, 2.3, 24],
  [5, PHOTOS, LOCAL, 2.9, 77],
  [6, UPGRADE, CHATGPT, 6.8, 71],
  [7, UPGRADE, CHATGPT, 4.4, 52],
  [9, PHOTOS, LOCAL, 2.2, 58],
  [10, CHARTS, KEY, 6.1, 63],
  [11, CHARTS, KEY, 8.7, 88],
  [11, CHARTS, CLAUDE, 12.7, 136],
  [12, CHARTS, CLAUDE, 7.3, 81],
  [13, SEARCH, CHATGPT, 4.9, 55],
  [14, SEARCH, CHATGPT, 3.4, 37],
  [14, SENSORS, LOCAL, 2.2, 64],
  [15, SENSORS, LOCAL, 1.1, 29],
  [17, SEARCH, KEY, 3.8, 42],
  [18, SEARCH, KEY, 6.4, 70],
  [19, SENSORS, CLAUDE, 8.2, 93],
  [20, SENSORS, CLAUDE, 5.1, 57],
  [21, SENSORS, LOCAL, 2.9, 83],
  [23, PHOTOS, LOCAL, 2.6, 69],
  [24, SENSORS, CLAUDE, 4.7, 51],
  [25, SEARCH, KEY, 7.9, 84],
  [26, SEARCH, CHATGPT, 3.5, 40],
  [27, CHARTS, CLAUDE, 5.8, 66],
  [28, CHARTS, CLAUDE, 4.1, 45],
]

function used({ each, price }: Model, millions: number): Used {
  const [input, output, reasoning, cacheRead, cacheWrite] = [each.input, each.output, each.reasoning, each.cacheRead, each.cacheWrite].map((one) => Math.round(one * millions)) as [number, number, number, number, number]
  const cost = price ? (input * price.input + (output + reasoning) * price.output + cacheRead * price.cacheRead + cacheWrite * price.cacheWrite) / 1e6 : null
  return { input, output, reasoning, cacheRead, cacheWrite, cost, unpriced: false }
}
const add = (all: Used[]): Used =>
  all.reduce((sum, one) => ({
    input: sum.input + one.input,
    output: sum.output + one.output,
    reasoning: sum.reasoning + one.reasoning,
    cacheRead: sum.cacheRead + one.cacheRead,
    cacheWrite: sum.cacheWrite + one.cacheWrite,
    cost: one.cost === null ? sum.cost : (sum.cost ?? 0) + one.cost,
    unpriced: sum.unpriced || one.unpriced,
  }))

type Work = (typeof WORK)[number]
function sums(work: Work[]): OwnSums {
  const minutes = work.reduce((sum, [, , , , minutes]) => sum + minutes, 0)
  const toolsRan = Math.round(minutes * 1.3)
  return {
    ...add(work.map(([, , model, millions]) => used(model, millions))),
    answers: Math.round(minutes * 0.9),
    unfinished: 0,
    worked: minutes * 60_000,
    waited: Math.round(minutes * 0.13) * 60_000,
    toolsRan,
    toolsFailed: Math.round(toolsRan * 0.04),
    toolsRefused: Math.round(toolsRan * 0.005),
  }
}
/** One line for all work with the same name, those with the most tokens first. */
function table(work: Work[], line: (work: Work) => Pick<OwnRow, "id" | "name" | "of">): OwnRow[] {
  const groups = new Map<string, Work[]>()
  for (const one of work) {
    const name = JSON.stringify(line(one))
    groups.set(name, [...(groups.get(name) ?? []), one])
  }
  return [...groups.values()].map((group) => ({ ...line(group[0]!), ...sums(group) })).sort((a, b) => tokensOf(b) - tokensOf(a))
}

const day = (number: number) => ago(number * 24 * 60).slice(0, 10)
const days = table(WORK, ([number]) => ({ id: null, name: day(number), of: null }))
const middle = Math.floor(days.length / 2)
const usual = days.length % 2 ? tokensOf(days[middle]!) : Math.floor((tokensOf(days[middle - 1]!) + tokensOf(days[middle]!)) / 2)
const usage: OwnUsage = {
  from: day(29),
  to: day(0),
  timeZone: "UTC",
  total: sums(WORK),
  standsOut: [
    { kind: "day", day: days[0]!.name!, tokens: tokensOf(days[0]!), usual },
    { kind: "limit", plan: CLAUDE.connection, host: TOWER.host, until: ago(-18 * 60 - 40) },
  ],
  days: days.toSorted((a, b) => b.name!.localeCompare(a.name!)),
  models: table(WORK, ([, , { service, model }]) => ({ id: service, name: model, of: null })),
  connections: table(WORK, ([, , { service, connection }]) => ({ id: connection, name: connection, of: service })),
  machines: table(WORK, ([, { machine, host }]) => ({ id: null, name: machine, of: host })),
  repositories: table(WORK, ([, { repository }]) => ({ id: null, name: repository, of: null })),
  sessions: table(WORK, ([, { id, title }]) => ({ id, name: title, of: null })),
}

const shown: UsageTotals = {
  from: day(30),
  to: day(1),
  timeZone: "UTC",
  days: WORK.map(([number, , model, millions]): UsageDay => ({ day: day(number), service: model.service, model: model.model, ...used(model, millions) })),
}

const people: PersonUsage[] = [
  { id: id(111), username: "alex", bot: false, ...add(shown.days) },
  { id: id(112), username: "kim", bot: false, ...add([used(KEY, 2.3), used(LOCAL, 1.8)]) },
  // Also with a service that has no known prices.
  { id: id(113), username: "riley", bot: false, ...add([used(KEY, 18.6), used(CLAUDE, 31.9), used(LOCAL, 9.3), { ...used(KEY, 4.2), cost: null, unpriced: true }]) },
  { id: id(114), username: "sam", bot: false, ...used(LOCAL, 14.7) },
]

/** What the server answers about it, by the method and path of a request. */
export const answers: Record<string, unknown> = {
  "GET /usage": usage,
  "GET /usage/shown": shown,
  "GET /people/usage": people,
}
