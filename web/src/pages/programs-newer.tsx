import { Alert, Button, Group, List, Loader, Select, Stack, Switch, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { type HostPrograms, type PartOfCheck, type ProgramOnHost, request, type TriedVersion, useChange } from "../api"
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

export const PLANS = { claude: "Claude", chatgpt: "ChatGPT" }

/** The plans that a version doesn't work with. */
const failingPlans = (parts: PartOfCheck[]) => parts.flatMap(({ part, state }) => (state === "failed" && (part === "claude" || part === "chatgpt") ? [part] : []))

/** Releases of OpenCode that the swarm wasn't tested with: looking for them, and trying one. */
export function NewerVersions({ programs }: { programs: HostPrograms }) {
  const { newer, tries } = programs
  const { tested, newest } = newer
  const look = useChange(() => request("POST", "/programs/look"))
  const setLooking = useChange((looks: boolean) => request("PUT", "/programs/looking", { looks }))
  const start = (version: string) => request("POST", "/programs/try", { version })
  const attempt = useChange(start)
  const enter = useChange(start, { quiet: true, done: () => modals.closeAll() })
  const canBuild = (tries.builder === "ready" || tries.restarts) && !tries.running
  const again = missingFixes(programs).flatMap(({ version, canTake }) => (canTake ? [] : [version]))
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
                {/* What the last check found is below. */}
                {newest.fitsClaude ? tries.last?.version !== newest.version && "Nobody has tested it with the swarm." : "It needs another Claude Code than the swarm has, so it can only come with an update of the swarm."}
              </Text>
            </div>
            {newest.fitsClaude && !again.includes(newest.version) && (
              <Button variant={tries.last?.version === newest.version ? "default" : "filled"} onClick={() => askFor(newest.version)} loading={attempt.isPending} disabled={!canBuild}>
                {tries.last?.version === newest.version ? `Build ${newest.version} again` : `Try ${newest.version}`}
              </Button>
            )}
          </Group>
        ) : (
          (newer.lookedAt || !newer.problem) && <Text size="sm">{newer.lookedAt ? "There is no newer release." : "The server hasn't looked for newer releases yet."}</Text>
        )}
        {tries.running && <Running tries={tries.running} tested={tested} />}
        {tries.last && !tries.running && <Result last={tries.last} programs={programs} />}
        <MissingFixes programs={programs} build={attempt.mutate} building={attempt.isPending} canBuild={canBuild} />
        <GoBackToTested programs={programs} />
        {((tries.builder === "missing" && !tries.restarts) || tries.builder === "unfitting") && (
          <Text size="sm" c="dimmed">
            {tries.builder === "missing"
              ? "This server can't build other versions right now, because its builder isn't running. To start it, run oc-swarm server on the server, or ./deploy/start in a copy of the source. If that doesn't help, restart the container \"builder\"."
              : "This server can't build other versions right now, because its builder is from another version of the swarm. To update it, run oc-swarm server on the server, or ./deploy/start in a copy of the source."}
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
          <Text span size="sm" fw={500} c={state === "failed" ? "red" : undefined}>
            {state === "waiting" && !over ? "Waits" : SAID[state]}
          </Text>
          {state === "running" && <Loader size={12} ml={6} aria-hidden />}
        </List.Item>
      ))}
    </List>
  )
}

function Result({ last, programs }: { last: TriedVersion; programs: HostPrograms }) {
  const { tested } = programs.newer
  const { color, title, text } = describe(
    last,
    failingPlans(last.parts).map((plan) => PLANS[plan]),
    names(programs.hosts.filter((host) => hasIt(host, last.version))),
  )
  return (
    <Alert color={color} title={title}>
      <Stack gap="sm">
        <Text size="sm">{text}</Text>
        {/* An earlier check says nothing about the version that this server came with. */}
        {last.parts.length > 0 && !last.outdated && <Parts parts={last.parts} tested={tested} over />}
        {last.endedAt && (
          <Text size="xs">
            <When at={last.endedAt} />
          </Text>
        )}
        {last.program && !last.outdated && <UseIt last={last} program={last.program} programs={programs} />}
      </Stack>
    </Alert>
  )
}

export const names = (hosts: ProgramOnHost[]) => hosts.map(({ name }) => name).join(", ")

/** Short enough for a button. */
export const onHosts = (hosts: ProgramOnHost[]) => (hosts.length > 2 ? `${hosts.length} hosts` : hosts.map(({ name }) => name).join(" and "))

/** Names of hosts can be long, so this takes more lines if it has to. */
export const GoBackButton = ({ to, ask, loading }: { to: string; ask: () => void; loading: boolean }) => (
  <Button variant="default" onClick={ask} loading={loading} h="auto" mih={36} py={6} maw="100%" styles={{ label: { whiteSpace: "normal", overflowWrap: "anywhere" } }}>
    {`Go back to ${to}`}
  </Button>
)

/** Whether an administrator chose this version for a host, after an earlier check maybe. */
const hasIt = ({ untested, openCode }: ProgramOnHost, version: string) => untested !== null && openCode === version

const ALL = "all"

/** On one host first, or on all of them. */
function UseIt({ last, program, programs: { hosts, mark, newer } }: { last: TriedVersion; program: string; programs: HostPrograms }) {
  const plans = failingPlans(last.parts)
  // Those that have it already, but from before an update of the swarm, come first.
  const has = (host: ProgramOnHost) => hasIt(host, last.version)
  const able = hosts.filter((host) => host.state !== "refuses" && host.state !== "tooOld" && !(has(host) && !host.untested?.missesFixes)).sort((a, b) => Number(has(b)) - Number(has(a)))
  const [chosen, setChosen] = useState<string | null>(null)
  const use = useChange((only: string[] | undefined) => request("POST", "/programs/use", { program, hosts: only, without: plans, mark }), { quiet: true, done: () => setChosen(null) })
  if (able.length === 0) return hosts.some(has) ? <Text size="sm">All hosts that can take it have it.</Text> : <Text size="sm">No host can take it now.</Text>
  const target = able.find(({ id }) => id === chosen) ?? (chosen === ALL && able.length > 1 ? undefined : able[0])
  const where = target ? target.name : "all hosts"
  const stuck = (target ? [target] : able).filter(({ openCode, untested }) => !untested && openCode !== newer.tested).map(({ name }) => name)
  const ask = () =>
    confirm({
      title: `Use OpenCode ${last.version} on ${where}?`,
      text: (
        <>
          {plans.length > 0 && (
            <Text span size="sm" display="block" mb="xs" fw={500}>
              {plansStop(
                plans.map((plan) => PLANS[plan]),
                last.version,
              )}
            </Text>
          )}
          <Text span size="sm" display="block" mb="xs">
            Nobody has tested this version with the swarm. Agents finish what they do first, and conversations stay. New prompts can wait for up to 10 minutes.
          </Text>
          <Text span size="sm" display="block">
            {stuck.length > 0
              ? `You may not be able to go back afterward on: ${stuck.join(", ")}. The check only tried going back to ${newer.tested}.`
              : `You can go back to ${newer.tested} with one click.`}
          </Text>
        </>
      ),
      action: "Use it",
      harmless: plans.length === 0,
      run: () => use.mutate(target && [target.id]),
    })
  return (
    <Stack gap="xs">
      {use.error && <Alert color="red">{use.error.message}</Alert>}
      <Group align="flex-end" gap="sm">
        <Select
          label="Where to use it"
          data={[...able.map(({ id, name }) => ({ value: id, label: name })), ...(able.length > 1 ? [{ value: ALL, label: "All hosts" }] : [])]}
          value={target ? target.id : ALL}
          onChange={setChosen}
          allowDeselect={false}
        />
        <Button onClick={ask} loading={use.isPending}>
          {`Use it on ${where}`}
        </Button>
      </Group>
      {able.length > 1 && target && (
        <Text size="sm">
          Start with one host, and see for some days whether agents there work as usual.
        </Text>
      )}
    </Stack>
  )
}

/** After an update of the swarm: what was built before it stays on its hosts until someone chooses. */
function missingFixes({ hosts, tries: { last, running } }: HostPrograms) {
  if (running) return []
  const missing = hosts.filter(({ untested }) => untested?.missesFixes)
  // One that was built again since only waits to be used.
  const waits = last?.program && !last.outdated ? last.version : null
  const versions = [...new Set(missing.map(({ openCode }) => openCode))].filter((version) => version !== null && version !== waits)
  return versions.map((version) => {
    const on = missing.filter(({ openCode }) => openCode === version)
    return { version: version!, on, canTake: on.every(({ untested }) => untested?.canTakeOwn) }
  })
}

function MissingFixes({ programs, build, building, canBuild }: { programs: HostPrograms; build: (version: string) => void; building: boolean; canBuild: boolean }) {
  const { openCode } = programs
  return missingFixes(programs).map(({ version, on, canTake }) => {
    return (
      <Alert key={version} color="yellow" title={`${names(on)}: the latest fixes of the swarm are missing`}>
        <Stack gap="sm" align="flex-start">
          <Text size="sm">
            {`OpenCode ${version} there was built before the last update of the swarm. Agents go on with it as before. `}
            {canTake
              ? `This swarm was tested with OpenCode ${openCode}, so you can use that with "Update all hosts" above.`
              : `This swarm was tested with OpenCode ${openCode}, which is older. Build ${version} again to get the fixes. After that, you can also go to ${openCode}.`}
          </Text>
          {!canTake && (
            <Button size="compact-sm" onClick={() => build(version)} loading={building} disabled={!canBuild}>
              {`Build ${version} again`}
            </Button>
          )}
        </Stack>
      </Alert>
    )
  })
}

/** For all hosts with a version that nobody tested. */
function GoBackToTested({ programs: { hosts, mark } }: { programs: HostPrograms }) {
  const able = hosts.filter(({ untested, goesBackTo }) => untested && goesBackTo)
  const back = useChange((only: string[]) => request("POST", "/programs/back", { mark, hosts: only }), { quiet: true })
  const versions = [...new Set(able.map(({ goesBackTo }) => goesBackTo))]
  if (able.length === 0) return null
  return (
    <Stack gap="xs" align="flex-start">
      {back.error && <Alert color="red">{back.error.message}</Alert>}
      {versions.map((version) => {
        const on = able.filter(({ goesBackTo }) => goesBackTo === version)
        const ask = () =>
          confirm({
            title: `Go back to OpenCode ${version}?`,
            text: `All conversations stay, also the latest ones. Agents finish what they do first, and new prompts can wait for up to 10 minutes. This is for: ${names(on)}.`,
            action: "Go back",
            harmless: true,
            run: () => back.mutate(on.map(({ id }) => id)),
          })
        return <GoBackButton key={version} to={`${version} on ${onHosts(on)}`} ask={ask} loading={back.isPending} />
      })}
    </Stack>
  )
}

const plansStop = (plans: string[], version: string) =>
  `Agents with a ${plans.join(" or ")} plan stop working on every host that gets ${version}. You can't see here who uses such a plan, so ask before you go on.`

/** `have` names the hosts that got it after an earlier check. */
function describe({ version, state, problem, outdated }: TriedVersion, plans: string[], have: string) {
  const name = `OpenCode ${version}`
  if (outdated) return { color: "gray", title: `${name} was checked before the last update of the swarm`, text: "Build it again before you use it on more hosts." }
  switch (state) {
    case "passed":
      return plans.length > 0
        ? { color: "yellow", title: `${name} doesn't work with ${plans.join(" and ")} plans`, text: `${plansStop(plans, version)} Everything else passed the check.` }
        : { color: "green", title: `${name} passed the check`, text: "No host gets it by itself. Nobody has tried it with real plans of Claude or ChatGPT." }
    case "refused":
      return { color: "red", title: `${name} can't be used`, text: have ? `${problem} No further host can get it. These have it from an earlier check: ${have}.` : `${problem} No host got it, and none can.` }
    case "unfinished":
      return { color: "yellow", title: `The check of ${name} didn't end`, text: `${problem} That says nothing about this version. You can try it again.` }
    case "stopped":
      return { color: "gray", title: `The check of ${name} was stopped`, text: `${have ? "Nothing changed on your hosts." : "No host got it."} You can try it again.` }
  }
}
