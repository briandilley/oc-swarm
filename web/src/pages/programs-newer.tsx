import { Alert, Button, Group, List, Loader, Stack, Switch, Text } from "@mantine/core"
import { modals } from "@mantine/modals"

import { type HostPrograms, type PartOfCheck, request, type TriedVersion, useChange } from "../api"
import { confirm, NameForm, openForm, Section, Setting, When } from "../parts"

const REGISTRY = "registry.npmjs.org"

/** What the server checks, in the order in which it does. */
const partName = (part: PartOfCheck["part"], tested: string) =>
  ({
    packages: "Get its packages, and check where they come from",
    fits: "Fits the swarm's own part of the program",
    basics: "Starts, answers, and asks before a command",
    sandbox: "Works with sandboxes, keys and subagents",
    claude: "Works with Claude plans",
    chatgpt: "Works with ChatGPT plans",
    back: `Can go back to OpenCode ${tested}`,
  })[part]

const PLANS = { claude: "Claude", chatgpt: "ChatGPT" }

/** The plans that a version doesn't work with. */
export const failingPlans = (parts: PartOfCheck[]) =>
  parts.flatMap(({ part, state }) => (state === "failed" && (part === "claude" || part === "chatgpt") ? [PLANS[part]] : []))

/** Releases of OpenCode that the swarm wasn't tested with: looking for them, and trying one. */
export function NewerVersions({ programs: { newer, tries } }: { programs: HostPrograms }) {
  const { tested, newest } = newer
  const look = useChange(() => request("POST", "/programs/look"))
  const setLooking = useChange((looks: boolean) => request("PUT", "/programs/looking", { looks }))
  const start = (version: string) => request("POST", "/programs/try", { version })
  const attempt = useChange(start)
  const enter = useChange(start, { quiet: true, done: () => modals.closeAll() })
  const canBuild = (tries.builder === "ready" || tries.restarts) && !tries.running
  const askFor = (version: string) => confirm({ title: `Try OpenCode ${version}?`, text: <Warning tested={tested} />, action: "Build and check", harmless: true, run: () => attempt.mutate(version) })
  const askForAnother = () =>
    openForm(
      "Try another version",
        <Stack>
          <div>
            <Warning tested={tested} />
          </div>
          <NameForm label="Version of OpenCode" description={`A release that is newer than ${tested}`} placeholder="2.7.0" button="Build and check" maxLength={40} save={enter.mutateAsync} />
        </Stack>,
    )
  return (
    <Section title="Newer versions" about={`The swarm was tested with OpenCode ${tested}. You can try a newer release before the swarm comes with it.`}>
      <Stack gap="md">
        {newer.problem && (
          <Alert color="yellow" title="The server can't look for newer versions">
            {`${newer.problem} Until that works, the server can't find or build other versions. Everything else works without it.`}
          </Alert>
        )}
        {newest ? (
          <Group justify="space-between" gap="sm">
            <div style={{ flex: "1 1 16rem" }}>
              <Text fw={500}>{`OpenCode ${newest.version} is out`}</Text>
              <Text size="sm" c="dimmed">
                Published <When at={newest.publishedAt} />.{" "}
                {newest.fitsClaude ? "Nobody has tested it with the swarm." : "It needs another Claude Code than the swarm has, so it can only come with an update of the swarm."}
              </Text>
            </div>
            {newest.fitsClaude && (
              <Button variant={tries.last?.version === newest.version ? "default" : "filled"} onClick={() => askFor(newest.version)} loading={attempt.isPending} disabled={!canBuild}>
                {tries.last?.version === newest.version ? `Build ${newest.version} again` : `Try ${newest.version}`}
              </Button>
            )}
          </Group>
        ) : (
          (newer.lookedAt || !newer.problem) && <Text size="sm">{newer.lookedAt ? "There is no newer release." : "The server hasn't looked for newer releases yet."}</Text>
        )}
        {tries.running && <Running tries={tries.running} tested={tested} />}
        {tries.last && !tries.running && <Result last={tries.last} tested={tested} />}
        {((tries.builder === "missing" && !tries.restarts) || tries.builder === "unfitting") && (
          <Text size="sm" c="dimmed">
            {tries.builder === "missing"
              ? "This server can't build other versions right now, because its builder isn't running. Run ./deploy/start on the server to start it. If that doesn't help, restart the container \"builder\"."
              : "This server can't build other versions right now, because its builder is from another version of the swarm. Run ./deploy/start on the server to update it."}
          </Text>
        )}
        <Group gap="sm">
          <Button variant="default" onClick={() => look.mutate()} loading={look.isPending}>
            Look for newer versions
          </Button>
          <Button variant="default" onClick={askForAnother} disabled={!canBuild}>
            Try another version
          </Button>
          {newer.lookedAt && (
            <Text size="sm" c="dimmed">
              Last answer: <When at={newer.lookedAt} />
            </Text>
          )}
        </Group>
        <Setting
          title="Look once a day"
          about={`The server asks ${REGISTRY}, where OpenCode is published. npm then sees the address of your server, and nothing about people or hosts. Nothing is built by itself.`}
        >
          <Switch checked={newer.looks} onChange={(event) => setLooking.mutate(event.currentTarget.checked)} disabled={setLooking.isPending} aria-label="Look once a day" />
        </Setting>
      </Stack>
    </Section>
  )
}

/** Before anything is downloaded or built. */
const Warning = ({ tested }: { tested: string }) =>
  [
    "The swarm wasn't tested with this version. Agents may stop working, or work in another way than you expect.",
    "The server builds and checks it first. That takes some minutes and downloads about 100 MB.",
    "The check can't tell whether Claude and ChatGPT accept it with real plans.",
    `No host gets it by itself. Your hosts keep what they have, and you can always stay with ${tested}.`,
  ].map((line) => (
    <Text key={line} span size="sm" display="block" mb="xs">
      {line}
    </Text>
  ))

function Running({ tries, tested }: { tries: NonNullable<HostPrograms["tries"]["running"]>; tested: string }) {
  const stop = useChange(() => request("DELETE", `/programs/try/${tries.id}`))
  return (
    <Alert color="indigo" title={`Building and checking OpenCode ${tries.version}`}>
      <Stack gap="sm" align="flex-start">
        <Text size="sm">
          {`${tries.by} started this at `}
          <When at={tries.startedAt} />. It takes some minutes. You can leave this page meanwhile.
        </Text>
        <Parts parts={tries.parts} tested={tested} />
        <Button size="compact-sm" variant="default" onClick={() => stop.mutate()} loading={stop.isPending}>
          Stop
        </Button>
      </Stack>
    </Alert>
  )
}

const SAID = { waiting: "Not checked", running: "Now", passed: "Works", failed: "Failed" }

function Parts({ parts, tested, over = false }: { parts: PartOfCheck[]; tested: string; over?: boolean }) {
  return (
    <List size="sm" listStyleType="none" spacing={4} aria-label="Parts of the check">
      {parts.map(({ part, state }) => (
        <List.Item key={part}>
          {partName(part, tested)}:{" "}
          <Text span size="sm" fw={500} c={state === "failed" ? "red" : state === "waiting" ? "dimmed" : undefined}>
            {state === "waiting" && !over ? "Waits" : SAID[state]}
          </Text>
          {state === "running" && <Loader size={12} ml={6} aria-hidden />}
        </List.Item>
      ))}
    </List>
  )
}

function Result({ last, tested }: { last: TriedVersion; tested: string }) {
  const plans = failingPlans(last.parts)
  const { color, title, text } = describe(last, plans)
  return (
    <Alert color={color} title={title}>
      <Stack gap="sm">
        <Text size="sm">{text}</Text>
        {last.parts.length > 0 && <Parts parts={last.parts} tested={tested} over />}
        {last.endedAt && (
          <Text size="xs" c="dimmed">
            <When at={last.endedAt} />
          </Text>
        )}
      </Stack>
    </Alert>
  )
}

export const plansStop = (plans: string[], version: string) =>
  `Agents with a ${plans.join(" or ")} plan stop working on every host that gets ${version}. You can't see here who uses such a plan, so ask before you go on.`

function describe({ version, state, problem }: TriedVersion, plans: string[]) {
  const name = `OpenCode ${version}`
  switch (state) {
    case "passed":
      return plans.length > 0
        ? { color: "yellow", title: `${name} doesn't work with ${plans.join(" and ")} plans`, text: `${plansStop(plans, version)} Everything else passed the check.` }
        : { color: "green", title: `${name} passed the check`, text: "No host got it by itself. Nobody has tried it with real plans of Claude or ChatGPT." }
    case "refused":
      return { color: "red", title: `${name} can't be used`, text: `${problem} No host got it, and none can.` }
    case "unfinished":
      return { color: "yellow", title: `The check of ${name} didn't end`, text: `${problem} That says nothing about this version. You can try it again.` }
    case "stopped":
      return { color: "gray", title: `The check of ${name} was stopped`, text: "No host got it. You can try it again." }
  }
}
