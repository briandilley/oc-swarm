import { Anchor, Box, Button, Group, SegmentedControl, Stack, Table, Text } from "@mantine/core"
import { useState } from "react"
import { Link } from "react-router"

import { type PersonUsage, type UsageDay, type UsageTotals, useApi, type Used } from "../api"
import { Empty, List, Loaded, Page, Section } from "../parts"

const PLAN = "claude-plan"
const SERVICES: Record<string, string> = {
  anthropic: "Anthropic",
  openai: "OpenAI",
  openrouter: "OpenRouter",
  [PLAN]: "Claude plan",
  other: "Other service",
}
const serviceLabel = (service: string) => SERVICES[service] ?? "Not known"
/** Services under someone's own address don't say more to anyone else. */
const modelLabel = ({ service, model }: { service: string; model: string | null }) =>
  model ?? (service === "other" ? "Not shown" : "Other or not known")

const KINDS: { key: keyof Tokens; label: string }[] = [
  { key: "input", label: "Input" },
  { key: "output", label: "Output" },
  { key: "reasoning", label: "Reasoning" },
  { key: "cacheRead", label: "Read from cache" },
  { key: "cacheWrite", label: "Written to cache" },
]
type Tokens = Pick<Used, "input" | "output" | "reasoning" | "cacheRead" | "cacheWrite">

const tokensOf = (used: Tokens) => KINDS.reduce((sum, { key }) => sum + used[key], 0)

/** People can fake their own numbers, so these may be far too large. */
const number = (amount: number) => {
  if (amount >= 1e15) return "over 999T"
  if (amount < 10_000) return amount.toLocaleString()
  return amount.toLocaleString(undefined, { notation: "compact", maximumFractionDigits: 1 })
}
const dollars = (amount: number) => {
  if (amount >= 1e9) return "over $1B"
  if (amount < 0.01) return "under $0.01"
  return amount.toLocaleString(undefined, { style: "currency", currency: "USD" })
}
/** With "or more" if some of it has no known price. */
const cost = ({ cost, unpriced }: Pick<Used, "cost" | "unpriced">) =>
  cost === null ? "–" : dollars(cost) + (unpriced ? " or more" : "")

const add = (all: Used[]): Used =>
  all.reduce(
    (sum, one) => ({
      input: sum.input + one.input,
      output: sum.output + one.output,
      reasoning: sum.reasoning + one.reasoning,
      cacheRead: sum.cacheRead + one.cacheRead,
      cacheWrite: sum.cacheWrite + one.cacheWrite,
      cost: one.cost === null ? sum.cost : (sum.cost ?? 0) + one.cost,
      unpriced: sum.unpriced || one.unpriced,
    }),
    { input: 0, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0, cost: null, unpriced: false },
  )

/** Dates have no time, so they are the same everywhere. */
const DAY = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", timeZone: "UTC" })
const dayLabel = (day: string) => DAY.format(new Date(`${day}T00:00:00Z`))

function daysBetween(from: string, to: string) {
  const days: string[] = []
  for (let day = new Date(`${from}T00:00:00Z`); days.length < 366; day.setUTCDate(day.getUTCDate() + 1)) {
    const text = day.toISOString().slice(0, 10)
    if (text > to) break
    days.push(text)
  }
  return days
}

/** One bar for each day. The table below has the same numbers. */
function Bars({ days }: { days: { day: string; tokens: number }[] }) {
  const most = Math.max(...days.map(({ tokens }) => tokens))
  const [first, last] = [days[0]!, days.at(-1)!]
  const top = days.find(({ tokens }) => tokens === most)!
  return (
    <div
      role="img"
      aria-label={`Tokens for each day from ${dayLabel(first.day)} to ${dayLabel(last.day)}. The most were ${number(most)} on ${dayLabel(top.day)}.`}
    >
      <Text size="xs" c="dimmed" mb={4}>
        Up to {number(most)} tokens a day
      </Text>
      <Group
        gap={2}
        h={96}
        align="flex-end"
        wrap="nowrap"
        style={{ borderBottom: "1px solid var(--mantine-color-default-border)" }}
      >
        {days.map(({ day, tokens }) => (
          <Box
            key={day}
            title={`${dayLabel(day)}: ${number(tokens)}`}
            bg="indigo"
            flex="1 1 0"
            h={`${(tokens / most) * 100}%`}
            mih={tokens > 0 ? 3 : 0}
          />
        ))}
      </Group>
      <Group justify="space-between" mt={4}>
        <Text size="xs" c="dimmed">
          {dayLabel(first.day)}
        </Text>
        <Text size="xs" c="dimmed">
          {dayLabel(last.day)}
        </Text>
      </Group>
    </div>
  )
}

/** All of it in one sentence, which says what the cost leaves out. */
function Sum({ days }: { days: UsageDay[] }) {
  const used = add(days)
  const leftOut = [
    days.some(({ service }) => service === PLAN) && "Claude plans",
    used.unpriced && "models that have no known price",
  ].filter(Boolean)
  if (used.cost === null) return <Text>{number(tokensOf(used))} tokens. No cost is known.</Text>
  return (
    <Text>
      {number(tokensOf(used))} tokens, an estimated {dollars(used.cost)}
      {leftOut.length > 0 && ` without ${leftOut.join(" and ")}`}.
    </Text>
  )
}

const ABOUT_COSTS =
  "Costs are estimates with the prices of that day. They leave out models that have no known price, and Claude " +
  "plans, which aren't billed for tokens. Claude plans also report less input than they really used."

/** Adds up what has the same label. */
function sumBy(days: UsageDay[], label: (day: UsageDay) => string) {
  const groups = new Map<string, UsageDay[]>()
  for (const day of days) groups.set(label(day), [...(groups.get(label(day)) ?? []), day])
  return [...groups.values()].map((group) => ({ ...group[0]!, ...add(group) }))
}

const TOKENS = ["Tokens", ...KINDS.map(({ label }) => label), "Estimated cost"]

const TokenCells = ({ used }: { used: Used }) => (
  <>
    <Table.Td>{number(tokensOf(used))}</Table.Td>
    {KINDS.map(({ key }) => (
      <Table.Td key={key}>{number(used[key])}</Table.Td>
    ))}
    <Table.Td>{cost(used)}</Table.Td>
  </>
)

/** Exactly what administrators see about one person, for them and for the person. */
export function Totals({ totals }: { totals: UsageTotals }) {
  const { days, from, to } = totals
  const [each, setEach] = useState(false)
  if (days.length === 0) return <Empty>Nothing was used in this time.</Empty>
  const tokens = new Map(sumBy(days, ({ day }) => day).map((one) => [one.day, tokensOf(one)]))
  const models = sumBy(days, ({ service, model }) => `${service} ${model}`).sort((a, b) => tokensOf(b) - tokensOf(a))
  return (
    <Stack>
      <Sum days={days} />
      <Bars days={daysBetween(from, to).map((day) => ({ day, tokens: tokens.get(day) ?? 0 }))} />
      <div role="group" aria-label="By model">
        <List head={["AI service", "Model", ...TOKENS]} minWidth={860}>
          {models.map((one) => (
            <Table.Tr key={`${one.service} ${one.model}`}>
              <Table.Td>{serviceLabel(one.service)}</Table.Td>
              <Table.Td style={{ overflowWrap: "anywhere" }}>{modelLabel(one)}</Table.Td>
              <TokenCells used={one} />
            </Table.Tr>
          ))}
        </List>
      </div>
      <Button
        variant="default"
        size="xs"
        aria-expanded={each}
        onClick={() => setEach(!each)}
        style={{ alignSelf: "start" }}
      >
        {each ? "Hide each day" : "Show each day"}
      </Button>
      {each && (
        <div role="group" aria-label="By day">
          <List head={["Day", "AI service", "Model", ...TOKENS]} minWidth={940}>
            {days.map((one) => (
              <Table.Tr key={`${one.day} ${one.service} ${one.model}`}>
                <Table.Td style={{ whiteSpace: "nowrap" }}>{dayLabel(one.day)}</Table.Td>
                <Table.Td>{serviceLabel(one.service)}</Table.Td>
                <Table.Td style={{ overflowWrap: "anywhere" }}>{modelLabel(one)}</Table.Td>
                <TokenCells used={one} />
              </Table.Tr>
            ))}
          </List>
        </div>
      )}
      <Text size="sm" c="dimmed">
        {ABOUT_COSTS} Days begin at midnight in the time zone {totals.timeZone}. Each one shows up once it is over in every time zone.
      </Text>
    </Stack>
  )
}

const PERIODS = ["7", "30", "90"]

function Period({ days, choose }: { days: string; choose: (days: string) => void }) {
  return (
    <SegmentedControl
      aria-label="Time"
      size="xs"
      value={days}
      onChange={choose}
      data={PERIODS.map((value) => ({ value, label: `${value} days` }))}
    />
  )
}

/** A person's own usage. */
export function Usage() {
  const [days, choose] = useState("30")
  const shown = useApi<UsageTotals>(`/usage/shown?days=${days}`, 60)
  return (
    <Page title="Usage" action={<Period days={days} choose={choose} />}>
      <Section
        title="What administrators see about you"
        about="Only this. Never your sessions or how many you have, what is in them, or when you work."
      >
        <Loaded query={shown}>{(totals) => <Totals totals={totals} />}</Loaded>
      </Section>
    </Page>
  )
}

/** The same about someone else, for administrators. */
export function UsageOfPerson({ id }: { id: string }) {
  const [days, choose] = useState("30")
  const totals = useApi<UsageTotals>(`/people/${id}/usage?days=${days}`, 60)
  return (
    <Section title="What their agents used" action={<Period days={days} choose={choose} />}>
      <Loaded query={totals}>{(totals) => <Totals totals={totals} />}</Loaded>
    </Section>
  )
}

export function UsageOfEveryone() {
  const [days, choose] = useState("30")
  const everyone = useApi<PersonUsage[]>(`/people/usage?days=${days}`, 60)
  return (
    <Page
      title="What agents use"
      about="Estimates, for days that are over. They come from people's own agents, so nobody can check them."
      up={[{ to: "/people", label: "People" }]}
      action={<Period days={days} choose={choose} />}
    >
      <Loaded query={everyone}>
        {(people) => (
          <>
            <List head={["Person", ...TOKENS]} minWidth={800}>
              {people.map((person) => (
                <Table.Tr key={person.id}>
                  <Table.Td>
                    <Anchor component={Link} to={`/people/${person.id}`}>
                      {person.username}
                    </Anchor>
                  </Table.Td>
                  <TokenCells used={person} />
                </Table.Tr>
              ))}
            </List>
            <Text size="sm" c="dimmed" mt="md">
              {ABOUT_COSTS}
            </Text>
          </>
        )}
      </Loaded>
    </Page>
  )
}
