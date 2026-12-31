import { Alert, Button, Code, Collapse, Group, Stack, Text, Textarea, TextInput } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"

import { type MachineSettings, request, useChange } from "../api"
import { difference, onlyChanges } from "../difference"
import { bytes, confirm, Setting, When } from "../parts"

type Setup = MachineSettings["setup"]
export type Image = { image: string; script: string }

/** As it is, with its lines. Nobody can trust what a script said. */
const Output = ({ label, children }: { label: string; children: string }) => (
  <Code block role="region" aria-label={label} tabIndex={0} mah={320} style={{ overflow: "auto", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
    {children}
  </Code>
)

const isSame = (one: Image, { image, script }: Image) => one.image.trim() === image && one.script.trim() === script.trim()

/** Earlier versions of the swarm made this one on each host, which new hosts don't have. */
const EARLIER_IMAGE = "swarm-tools"

/** What a new machine starts with, and what an existing one has. */
export const imageOf = ({ image, setup }: MachineSettings): Image =>
  image ? { image, script: setup.script } : setup.standard

/** For containers, which any image from a registry can be. */
export function ImageFields({ machine, value, change }: { machine: MachineSettings; value: Image; change: (value: Image) => void }) {
  const { standard } = machine.setup
  return (
    <>
      <TextInput
        label="Image"
        description="The host downloads it, unless it has it already."
        placeholder={standard.image}
        value={value.image}
        onChange={(event) => change({ ...value, image: event.currentTarget.value })}
        required
        autoCapitalize="none"
        spellCheck={false}
      />
      <Textarea
        label="Script"
        description="Runs once as root, to add what agents need. New sandboxes are made from the result. Empty means the image as it is."
        value={value.script}
        onChange={(event) => change({ ...value, script: event.currentTarget.value })}
        styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)", fontSize: "var(--mantine-font-size-xs)", whiteSpace: "pre", overflowX: "auto" } }}
        autosize
        minRows={4}
        maxRows={12}
        autoCapitalize="none"
        spellCheck={false}
      />
      {value.script.trim() && (
        <Text size="sm" c="dimmed">
          Everyone who uses this machine can read what the script leaves behind, so leave out passwords and keys.
          {machine.network !== "normal" &&
            " The script can reach the whole internet, also sites that you didn't approve, but never your home network."}
        </Text>
      )}
      {!isSame(value, standard) && (
        <Group>
          <Button size="xs" variant="default" onClick={() => change(standard)}>
            Use the standard setup
          </Button>
        </Group>
      )}
    </>
  )
}

/** In words, such as "2 min 5 s". */
const time = (seconds: number) => (seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`)

function about({ setup: { script, progress }, host, network }: MachineSettings) {
  if (!network) return "The host sets it up once you choose a network."
  if (!host.online) return "The host is offline, so it can't say how far it is."
  if (!progress) return "The host hasn't said how far it is yet."
  const { state, since, problem, madeAt, seconds, sizeBytes } = progress
  const wait = madeAt ? "Until then, new sandboxes get the one from before." : "New sandboxes wait for that."
  switch (state) {
    case "waiting":
      return `Waits to be set up. ${problem || wait}`
    case "downloading":
      return (
        <>
          The host downloads it since <When at={since} />. {wait}
        </>
      )
    case "running":
      return (
        <>
          Its script runs since <When at={since} />. That can take several minutes. {wait}
        </>
      )
    case "saving":
      return `The host saves what the script added. ${wait}`
    case "failed":
      return "It couldn't be set up."
    case "ready":
      if (!script) return `Ready, without a script. It has ${bytes(sizeBytes ?? 0)}.`
      return (
        <>
          Ready since <When at={madeAt ?? since} />. That took {time(seconds ?? 0)}, and it has {bytes(sizeBytes ?? 0)}.
        </>
      )
  }
}

/** How far the host is with the image of a machine, and what is wrong with it. */
export function ImageSetup({ machine, path }: { machine: MachineSettings; path: string }) {
  const { setup, host, backend } = machine
  const { progress, standard } = setup
  const again = useChange(() => request("POST", `${path}/setup`))
  const use = useChange((next: Image) =>
    request("PATCH", path, { sandboxes: { backend, ...next, cpuMillis: machine.cpuMillis, memoryMb: machine.memoryMb } }),
  )
  if (!host.backends.find(({ name }) => name === backend)?.containers) return null
  const isStandard = isSame({ image: machine.image, script: setup.script }, standard)
  const canRun = progress?.state === "ready" || progress?.state === "failed"
  const useStandard = !isStandard && (
    <Button
      size="xs"
      variant="default"
      loading={use.isPending}
      onClick={() =>
        confirm({
          title: "Use the standard setup?",
          text: `${machine.name} then uses ${standard.image} and the script of the swarm, instead of its own. Existing sandboxes stay as they are until someone resets them.`,
          action: "Use the standard setup",
          run: () => use.mutate(standard),
          harmless: true,
        })
      }
    >
      Use the standard setup
    </Button>
  )
  return (
    <>
      <Setting title="Image" about={about(machine)}>
        <Button
          size="xs"
          variant="default"
          disabled={!canRun || !host.online}
          loading={again.isPending}
          aria-label="Set up the image again"
          onClick={() =>
            confirm({
              title: "Set it up again?",
              text: setup.script
                ? "The host gets the newest image and runs the script again, for newer packages. New sandboxes get the one from before until that is done. Existing ones stay as they are until someone resets them."
                : "The host looks for a newer version of the image. Existing sandboxes stay as they are until someone resets them.",
              action: "Run again",
              run: again.mutate,
              harmless: true,
            })
          }
        >
          Run again
        </Button>
      </Setting>
      {setup.needsUpdate && (
        <Alert color="yellow" mb="sm">
          This host needs an update first. Its worker is too old to run a script, so nobody can make a new sandbox here yet.
        </Alert>
      )}
      {progress?.state === "failed" && (
        <Alert color="red" title="The image couldn't be set up" mb="sm">
          <Stack gap="sm">
            <Text size="sm">
              {progress.problem}{" "}
              {setup.usesEarlier
                ? "New sandboxes get the last image that worked, with the tools from before your change."
                : progress.madeAt
                  ? "New sandboxes get the one from before."
                  : setup.script
                    ? "Nobody can make a new sandbox here until it works."
                    : "New sandboxes will most likely fail too."}
            </Text>
            {progress.output && <Output label="The end of what the script said">{progress.output}</Output>}
            {useStandard && <Group>{useStandard}</Group>}
          </Stack>
        </Alert>
      )}
      {progress?.missing && progress.missing.length > 0 && progress.state !== "failed" && (
        <Alert color="yellow" title={`This image has no ${progress.missing.join(" and no ")}`} mb="sm">
          <Stack gap="sm">
            <Text size="sm">
              {progress.missing.includes("git") && "Sessions can't clone repositories or show changes without git. "}
              {progress.missing.includes("ca-certificates") && "Most programs can't connect to anything with HTTPS without ca-certificates. "}
              Add {progress.missing.length === 1 ? "it" : "both"} in the script.
            </Text>
            {useStandard && <Group>{useStandard}</Group>}
          </Stack>
        </Alert>
      )}
      {machine.image === EARLIER_IMAGE && progress?.state !== "failed" && (
        <Alert color="blue" title="There is a newer setup" mb="sm">
          <Stack gap="sm">
            <Text size="sm">The swarm doesn't update the image {EARLIER_IMAGE} any more. The standard setup has newer tools, and more of them.</Text>
            {useStandard && <Group>{useStandard}</Group>}
          </Stack>
        </Alert>
      )}
      {setup.standardChanged && <StandardChanged setup={setup} path={path} use={() => use.mutate({ image: machine.image, script: standard.script })} />}
    </>
  )
}

const MARKS = { same: " ", added: "+", removed: "-" }

/** Nothing replaces what someone saved, so they have to hear that there is something newer. */
function StandardChanged({ setup, path, use }: { setup: Setup; path: string; use: () => void }) {
  const [isOpen, { toggle }] = useDisclosure()
  const keep = useChange(() => request("POST", `${path}/setup/keep`))
  const lines = () =>
    onlyChanges(difference(setup.script, setup.standard.script)).map((line) => (line ? `${MARKS[line.kind]} ${line.text}` : "..."))
  return (
    <Alert color="yellow" title="The standard script has changed since" mb="sm">
      <Stack gap="sm">
        <Text size="sm">A newer version of the swarm brought another one. Yours stays as it is.</Text>
        <Group gap="xs">
          <Button size="xs" variant="default" onClick={toggle} aria-expanded={isOpen}>
            {isOpen ? "Hide the difference" : "Show the difference"}
          </Button>
          <Button size="xs" variant="default" onClick={use}>
            Use the new one
          </Button>
          <Button size="xs" variant="default" loading={keep.isPending} onClick={() => keep.mutate()}>
            Keep mine
          </Button>
        </Group>
        <Collapse expanded={isOpen}>
          <Text size="sm" mb={4}>
            Lines with a plus are only in the new one, and lines with a minus only in yours.
          </Text>
          <Output label="The difference">{isOpen ? lines().join("\n") : ""}</Output>
        </Collapse>
      </Stack>
    </Alert>
  )
}
