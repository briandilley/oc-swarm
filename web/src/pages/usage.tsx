import {
  Anchor,
  Box,
  Button,
  Group,
  List as MantineList,
  SegmentedControl,
  SimpleGrid,
  Stack,
  Table,
  Text,
} from "@mantine/core"
import { type ReactNode, useState } from "react"
import { Link } from "react-router"

import {
  type OwnRow,
  type OwnSums,
  type OwnUsage,
  type PersonUsage,
  type UsageDay,
  type UsageFact,
  type UsageTotals,
  useApi,
} from "../api"
import { inList } from "../../../plugin/src/computers"
import { amount as number, dollars, inWords, tokensOf, type Used } from "../../../plugin/src/used"
import { Empty, List, Loaded, Page, Section } from "../parts"

const PLANS: Record<string, string> = { "claude-plan": "Claude plan", "chatgpt-plan": "ChatGPT plan" }
const SERVICES: Record<string, string> = {
  anthropic: "Anthropic",
  openai: "OpenAI",
  openrouter: "OpenRouter",
  ...PLANS,
  shared: "Shared local models",
  other: "Other service",
}
const serviceLabel = (service: string) => SERVICES[service] ?? "Not known"
/** Services under someone's own address don't say more to anyone else. */
const modelLabel = ({ service, model }: { service: string; model: string | null }) =>
  model ?? (service === "other" ? "Not shown" : "Other or not known")

const KINDS: { key: Exclude<keyof Used, "cost" | "unpriced">; label: string }[] = [
  { key: "input", label: "Input" },
  { key: "output", label: "Output" },
  { key: "reasoning", label: "Reasoning" },
  { key: "cacheRead", label: "Read from cache" },
  { key: "cacheWrite", label: "Written to cache" },
]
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

/** One bar for each day. A table below has the same numbers. */
function Bars({ label, days, show }: {
  label: string
  days: { day: string; amount: number }[]
  show: (amount: number) => string
}) {
  const most = Math.max(...days.map(({ amount }) => amount))
  const [first, last] = [days[0]!, days.at(-1)!]
  const top = days.find(({ amount }) => amount === most)!
  const about = most > 0 ? `The most was ${show(most)} on ${dayLabel(top.day)}.` : "There was none."
  return (
    <div role="img" aria-label={`${label} for each day from ${dayLabel(first.day)} to ${dayLabel(last.day)}. ${about}`}>
      <Text size="xs" c="dimmed" mb={4}>
        {about}
      </Text>
      <Group
        gap={2}
        h={96}
        align="flex-end"
        wrap="nowrap"
        style={{ borderBottom: "1px solid var(--mantine-color-default-border)" }}
      >
        {days.map(({ day, amount }) => (
          <Box
            key={day}
            title={`${dayLabel(day)}: ${show(amount)}`}
            bg="indigo"
            flex="1 1 0"
            h={most > 0 ? `${(amount / most) * 100}%` : 0}
            mih={amount > 0 ? 3 : 0}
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

const ABOUT_COSTS =
  "Costs are estimates with the prices of that day. They leave out models that have no known price, and Claude " +
  "and ChatGPT plans, which aren't billed for tokens. Claude plans also report less input than they really used."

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
  return (
    <Stack>
      <OfAgents totals={totals} />
      {totals.bots.length > 0 && (
        <div role="group" aria-label="By bot">
          <List head={["Bot", ...TOKENS]} minWidth={760}>
            {totals.bots.map((bot, at) => (
              <Table.Tr key={at}>
                <Table.Td style={{ overflowWrap: "anywhere" }}>{bot.name}</Table.Td>
                <TokenCells used={bot} />
              </Table.Tr>
            ))}
          </List>
        </div>
      )}
    </Stack>
  )
}

function OfAgents({ totals }: { totals: UsageTotals }) {
  const { days, from, to } = totals
  const [each, setEach] = useState(false)
  if (days.length === 0) return <Empty>Nothing was used in this time.</Empty>
  const tokens = new Map(sumBy(days, ({ day }) => day).map((one) => [one.day, tokensOf(one)]))
  const models = sumBy(days, ({ service, model }) => `${service} ${model}`).sort((a, b) => tokensOf(b) - tokensOf(a))
  return (
    <Stack>
      <Text>{inWords({ ...add(days), plan: days.some(({ service }) => service in PLANS) })}.</Text>
      <Bars
        label="Tokens"
        days={daysBetween(from, to).map((day) => ({ day, amount: tokens.get(day) ?? 0 }))}
        show={number}
      />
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

/** Hours and minutes, which is as exact as this can be. */
function duration(milliseconds: number) {
  const minutes = Math.round(milliseconds / 60_000)
  if (milliseconds === 0) return "0 min"
  if (minutes < 1) return "under 1 min"
  if (minutes < 60) return `${minutes} min`
  return `${Math.floor(minutes / 60).toLocaleString()} h ${minutes % 60} min`
}

const count = (amount: number, one: string) => `${amount.toLocaleString()} ${one}${amount === 1 ? "" : "s"}`

function Fact({ fact }: { fact: UsageFact }) {
  switch (fact.kind) {
    case "day":
      return (
        `On ${dayLabel(fact.day)}, your agents used ${number(fact.tokens)} tokens. ` +
        `On the usual day, it was ${number(fact.usual)}.`
      )
    case "session":
      return (
        <>
          The session{" "}
          <Anchor component={Link} to={`/sessions/${fact.id}`}>
            {fact.title || "New session"}
          </Anchor>{" "}
          used {number(fact.tokens)} of all {number(fact.all)} tokens.
        </>
      )
    case "tools":
      return `${fact.failed.toLocaleString()} of ${count(fact.ran, "tool")} that ran failed.`
    case "waited":
      return `Your agents waited ${duration(fact.waited)} for your answers, and worked ${duration(fact.worked)}.`
    case "limit": {
      const until = new Date(fact.until).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })
      return `${fact.plan}${fact.machines.length ? ` on ${inList(fact.machines)}` : ""} reached its limit. It can be used again after ${until}.`
    }
  }
}

function Stat({ label, value, about }: { label: string; value: string; about?: string | false }) {
  return (
    <div>
      <Text size="sm" c="dimmed">
        {label}
      </Text>
      <Text size="xl">{value}</Text>
      {about && (
        <Text size="xs" c="dimmed">
          {about}
        </Text>
      )}
    </div>
  )
}

const FEW = 10
/** The server sends one more if there are more. */
const MOST = 100

function OwnTable(props: {
  title: string
  head: string[]
  rows: OwnRow[]
  /** The first cells of a line. */
  cells: (row: OwnRow) => ReactNode[]
  /** Time belongs to no model or connection. */
  noTime?: boolean
}) {
  const [all, setAll] = useState(false)
  const rows = props.rows.slice(0, all ? MOST : FEW)
  return (
    <Section title={props.title}>
      <List head={[...props.head, ...TOKENS, ...(props.noTime ? [] : ["Time worked"])]} minWidth={860}>
        {rows.map((row, n) => (
          <Table.Tr key={n}>
            {props.cells(row).map((cell, n) => (
              <Table.Td key={n} style={{ overflowWrap: "anywhere" }}>
                {cell}
              </Table.Td>
            ))}
            <TokenCells used={row} />
            {!props.noTime && <Table.Td style={{ whiteSpace: "nowrap" }}>{duration(row.worked)}</Table.Td>}
          </Table.Tr>
        ))}
      </List>
      {props.rows.length > FEW && (
        <Button variant="default" size="xs" mt="sm" aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? "Show fewer" : `Show ${props.rows.length > MOST ? `the first ${MOST}` : `all ${props.rows.length}`}`}
        </Button>
      )}
      {all && props.rows.length > MOST && (
        <Text size="sm" c="dimmed" mt="sm">
          There are more. The CSV file has all of them.
        </Text>
      )}
    </Section>
  )
}

const DELETED = "Deleted sessions"

const MEASURES = {
  tokens: { label: "Tokens", of: tokensOf, show: number },
  cost: {
    label: "Estimated cost",
    of: (sums: OwnSums) => sums.cost ?? 0,
    show: (amount: number) => (amount > 0 ? dollars(amount) : "$0"),
  },
  worked: { label: "Time worked", of: (sums: OwnSums) => sums.worked, show: duration },
}

function Own({ usage, days }: { usage: OwnUsage; days: string }) {
  const [measure, setMeasure] = useState<keyof typeof MEASURES>("tokens")
  const { total, from, to } = usage
  const { label, of, show } = MEASURES[measure]
  const byDay = new Map(usage.days.map((day) => [day.name, of(day)]))
  const plans = usage.models.some(({ id }) => id !== null && id in PLANS)
  const leftOut = [plans && "AI plans", total.unpriced && "models that have no known price"].filter(Boolean)
  return (
    <>
      <Section title="In total">
        <SimpleGrid cols={{ base: 2, sm: 4 }}>
          <Stat label="Tokens" value={number(tokensOf(total))} about={`in ${count(total.answers, "answer")}`} />
          <Stat
            label="Estimated cost"
            value={total.cost === null ? "–" : dollars(total.cost)}
            about={leftOut.length > 0 && `${total.cost === null ? "None for" : "without"} ${leftOut.join(" and ")}`}
          />
          <Stat
            label="Time worked"
            value={duration(total.worked)}
            about={`waited ${duration(total.waited)} of that for you`}
          />
          <Stat
            label="Tools that ran"
            value={total.toolsRan.toLocaleString()}
            about={`${total.toolsFailed.toLocaleString()} failed, and you refused ${total.toolsRefused.toLocaleString()} more`}
          />
        </SimpleGrid>
        {total.unfinished > 0 && (
          <Text size="sm" mt="md">
            {count(total.unfinished, "answer")} ended early. What {total.unfinished === 1 ? "it" : "they"} used isn't known.
          </Text>
        )}
      </Section>
      {usage.standsOut.length > 0 && (
        <Section title="What stands out">
          <MantineList spacing="xs">
            {usage.standsOut.map((fact) => (
              <MantineList.Item key={fact.kind}>
                <Fact fact={fact} />
              </MantineList.Item>
            ))}
          </MantineList>
        </Section>
      )}
      <Section
        title="By day"
        action={
          <SegmentedControl
            aria-label="What the bars show"
            size="xs"
            value={measure}
            onChange={(value) => setMeasure(value as keyof typeof MEASURES)}
            data={Object.entries(MEASURES).map(([value, { label }]) => ({ value, label }))}
          />
        }
      >
        <Bars
          label={label}
          days={daysBetween(from, to).map((day) => ({ day, amount: byDay.get(day) ?? 0 }))}
          show={show}
        />
      </Section>
      <OwnTable title="Each day" head={["Day"]} rows={usage.days} cells={({ name }) => [dayLabel(name!)]} />
      <OwnTable
        title="Models"
        head={["Model", "AI service"]}
        rows={usage.models}
        cells={({ id, name }) => [name ?? "Not known", serviceLabel(id === "compatible" ? "other" : id!)]}
        noTime
      />
      <OwnTable
        title="AI connections"
        head={["Connection", "AI service"]}
        rows={usage.connections}
        cells={({ id, name, of }) => [
          name ?? (id ? "Disconnected" : "Not known"),
          serviceLabel(of === "compatible" ? "other" : of!),
        ]}
        noTime
      />
      <OwnTable
        title="Machines"
        head={["Machine"]}
        rows={usage.machines}
        cells={({ id, name }) => [id ? DELETED : name]}
      />
      <OwnTable
        title="Repositories"
        head={["Repository"]}
        rows={usage.repositories}
        cells={({ id, name }) => [id ? DELETED : (name?.replace("https://", "") ?? "None")]}
      />
      <OwnTable
        title="Sessions"
        head={["Session"]}
        rows={usage.sessions}
        cells={({ id, name }) => [
          id === "deleted" ? (
            DELETED
          ) : (
            <Anchor component={Link} to={`/sessions/${id}`}>
              {name || "New session"}
            </Anchor>
          ),
        ]}
      />
      <Text size="sm" c="dimmed">
        {ABOUT_COSTS} Days begin at midnight in the time zone {usage.timeZone}.
      </Text>
      <div>
        <Button component="a" href={`/api/usage/export?days=${days}`} download variant="default">
          Export as CSV
        </Button>
      </div>
    </>
  )
}

/** A person's own usage. */
export function Usage() {
  const [days, choose] = useState("30")
  const own = useApi<OwnUsage>(`/usage?days=${days}`, 60)
  const shown = useApi<UsageTotals>(`/usage/shown?days=${days}`, 60)
  return (
    <Page title="Usage" about="What your agents used." action={<Period days={days} choose={choose} />}>
      <Loaded query={own}>
        {(usage) =>
          usage.days.length > 0 ? (
            <Own usage={usage} days={days} />
          ) : (
            <Empty>Your agents used nothing in this time.</Empty>
          )
        }
      </Loaded>
      <Section
        title="What administrators see about you"
        about="Only this, and where your bots work. Never your sessions or how many you have, what is in them, or when you work."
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
                    {person.bot ? (
                      person.username
                    ) : (
                      <Anchor component={Link} to={`/people/${person.id}`}>
                        {person.username}
                      </Anchor>
                    )}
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
