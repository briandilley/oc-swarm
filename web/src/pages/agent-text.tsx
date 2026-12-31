import { Alert, Anchor, Button, Collapse, Group, Loader, Paper, Stack, Table, Text, Textarea } from "@mantine/core"
import { useDebouncedValue, useDisclosure } from "@mantine/hooks"
import { modals } from "@mantine/modals"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { type ReactNode, useState } from "react"
import { Link, useParams } from "react-router"

import { type AgentText, client, type MachineSettings, request, type Session, type Told, useApi, useChange } from "../api"
import { confirm, Loaded, Page, Section } from "../parts"

const TITLE = "What agents are told"

/** As it is, with its lines. */
const Plain = ({ children }: { children: string }) => (
  <Text size="sm" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
    {children}
  </Text>
)

/** Services count differently, so this is only good to compare. */
const tokens = (text: string) => `About ${(Math.max(1, Math.round(text.length / 40)) * 10).toLocaleString("en")} tokens`

export function SwarmTextPage() {
  const shown = useApi<AgentText>("/agent-text")
  return (
    <Page title={TITLE} up={[{ to: "/hosts", label: "Hosts" }]} about={<About />}>
      <Loaded query={shown}>
        {(shown) => (
          <>
            <Editor path="/agent-text" shown={shown} back="Go back to the standard one" />
            {shown.machines.length > 0 && (
              <Section title="Machines with their own text" about="Nothing that you change above reaches these.">
                <Stack gap={4}>
                  {shown.machines.map(({ id, hostId, name }) => (
                    <Anchor key={id} component={Link} to={`/hosts/${hostId}/machines/${id}/agent-text`} size="sm">
                      {name}
                    </Anchor>
                  ))}
                </Stack>
              </Section>
            )}
          </>
        )}
      </Loaded>
    </Page>
  )
}

export function MachineTextPage() {
  const { host, id } = useParams()
  const path = `/hosts/${host}/machines/${id}`
  const machine = useApi<MachineSettings>(path)
  const shown = useApi<AgentText>(`${path}/agent-text`)
  const [isOpen, { open, close }] = useDisclosure()
  return (
    <Loaded query={machine}>
      {(machine) => (
        <Page
          title={TITLE}
          up={[
            { to: "/hosts", label: "Hosts" },
            { to: `/hosts/${host}`, label: machine.host.name },
            { to: path, label: machine.name },
          ]}
          about={<About />}
        >
          <Loaded query={shown}>
            {(shown) =>
              shown.own || isOpen ? (
                <Editor path={`${path}/agent-text`} machine={machine.id} shown={shown} back="Use the text of the swarm" left={close} />
              ) : (
                <Section
                  title="The text of the swarm"
                  about={
                    <>
                      {machine.name} has no text of its own, so it uses{" "}
                      <Anchor component={Link} to="/hosts/agent-text" size="sm">
                        that of the swarm
                      </Anchor>
                      .
                    </>
                  }
                  action={
                    <Button size="xs" variant="default" onClick={open}>
                      Write its own
                    </Button>
                  }
                >
                  <Plain>{shown.text}</Plain>
                </Section>
              )
            }
          </Loaded>
        </Page>
      )}
    </Loaded>
  )
}

const About = () => (
  <>
    Each new agent gets this before its first prompt, so that it knows where it works. The AGENTS.md of a repository comes
    after it and counts more. Sessions that have started keep the text they got.
  </>
)

function Editor(props: { path: string; machine?: string; shown: AgentText; back: string; left?: () => void }) {
  const { path, machine, shown, left } = props
  const [draft, setDraft] = useState<string>()
  const text = draft ?? shown.text
  const [tried] = useDebouncedValue(text, 300)
  const preview = useQuery({
    queryKey: ["agent-text-preview", machine, tried],
    queryFn: () => request<{ told: string; problem: string | null }>("POST", "/agent-text/preview", { text: tried, machineId: machine }),
    placeholderData: keepPreviousData,
  })
  const set = async (text: string | null) => {
    await request("PUT", path, { text })
    // Else the page would show the old one for a moment, and someone could go on typing in that.
    await client.refetchQueries({ queryKey: [path] })
  }
  const save = useChange(
    async (sent: string) => {
      await set(sent)
      // What someone typed in the meantime, or before they kept the saved one, stays.
      setDraft((now) => (now === sent ? undefined : now))
    },
    { quiet: true },
  )
  const goBack = useChange(async () => {
    await set(null)
    setDraft(undefined)
    left?.()
  })
  const problem = save.error?.message ?? preview.error?.message ?? preview.data?.problem
  const isNew = machine !== undefined && !shown.own
  return (
    <>
      {shown.standardChanged && <StandardChanged shown={shown} keep={() => save.mutate(shown.text)} />}
      <form
        onSubmit={(event) => {
          event.preventDefault()
          save.mutate(text)
        }}
      >
        <Stack gap="sm">
          <Textarea
            label="Text"
            description="Everybody whose agents work here can read it, so leave out passwords and keys. It only informs agents. What they may do doesn't depend on it."
            value={text}
            error={problem}
            onChange={(event) => {
              setDraft(event.currentTarget.value)
              save.reset()
            }}
            autosize
            minRows={10}
            maxRows={30}
          />
          <Group justify="space-between">
            <Text size="sm" c="dimmed">
              {preview.data && `${tokens(preview.data.told)}, which go along with nearly every request to the AI service.`}
            </Text>
            <Group gap="xs">
              {isNew && (
                <Button variant="default" onClick={left}>
                  Cancel
                </Button>
              )}
              {shown.own && (
                <Button
                  variant="default"
                  onClick={() =>
                    confirm({ title: `${props.back}?`, text: "This deletes the text that you see here.", action: props.back, run: goBack.mutate })
                  }
                >
                  {props.back}
                </Button>
              )}
              <Button type="submit" loading={save.isPending} disabled={!isNew && text === shown.text}>
                Save
              </Button>
            </Group>
          </Group>
        </Stack>
      </form>
      <Section title="What the swarm fills in" about="Each of these becomes what is true for the sandbox. Some become nothing if there is nothing to say.">
        <Table verticalSpacing={4}>
          <Table.Tbody>
            {shown.placeholders.map(({ name, about }) => (
              <Table.Tr key={name}>
                <Table.Td w={120} ff="monospace" fz="sm">{`{${name}}`}</Table.Td>
                <Table.Td>{about}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Section>
      <Section
        title="What an agent gets"
        about={
          machine
            ? "An example with the settings of this machine. What its sandboxes have inside may differ."
            : "An example with a machine that doesn't exist. Its sandboxes are containers with everything the text can name."
        }
      >
        {preview.data ? <Plain>{preview.data.told}</Plain> : preview.error ? <Text size="sm">There is no example right now.</Text> : <Loader size="sm" aria-label="Loading" />}
      </Section>
    </>
  )
}

/** Nothing replaces what someone wrote, so they have to hear that there is something newer. */
function StandardChanged({ shown, keep }: { shown: AgentText; keep: () => void }) {
  const [isOpen, { toggle }] = useDisclosure()
  return (
    <Alert color="yellow" title="The standard text has changed since">
      <Stack gap="sm">
        <Text size="sm">A newer version of the swarm brought another one. Yours stays as it is.</Text>
        <Group gap="xs">
          <Button size="xs" variant="default" onClick={toggle} aria-expanded={isOpen}>
            {isOpen ? "Hide the standard one" : "Show the standard one"}
          </Button>
          <Button size="xs" variant="default" onClick={keep}>
            Keep mine
          </Button>
        </Group>
        <Collapse expanded={isOpen}>
          <Paper withBorder p="sm">
            <Plain>{shown.standard}</Plain>
          </Paper>
        </Collapse>
      </Stack>
    </Alert>
  )
}

/** For a machine's settings. */
export function aboutText(shown: AgentText | undefined): ReactNode {
  if (!shown) return "About where they work."
  if (!shown.own) return "The text of the swarm."
  return shown.standardChanged ? "A text of its own. The standard one has changed since." : "A text of its own."
}

export function WasTold({ session: { id } }: { session: Session }) {
  const open = () => void modals.open({ title: "What this agent was told", size: "lg", children: <WhatWasTold id={id} /> })
  return (
    <Anchor component="button" type="button" fz="inherit" onClick={open}>
      What this agent was told
    </Anchor>
  )
}

function WhatWasTold({ id }: { id: string }) {
  const told = useApi<Told>(`/sessions/${id}/told`)
  return (
    <Loaded query={told}>
      {({ told, why }) =>
        told === null ? (
          <Text size="sm">{why}</Text>
        ) : (
          <Stack gap="sm">
            <Text size="sm" c="dimmed">
              About where it works, before its first prompt. If the repository has an AGENTS.md, that came next and counts more.
            </Text>
            <Plain>{told}</Plain>
          </Stack>
        )
      }
    </Loaded>
  )
}
