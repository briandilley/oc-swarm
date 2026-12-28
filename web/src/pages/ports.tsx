import { Alert, Anchor, Badge, Button, Code, Group, List as Points, Loader, Modal, NumberInput, Stack, Table, Text } from "@mantine/core"
import { useEffect, useState } from "react"

import { request, type Sandbox, useApi, useChange } from "../api"
import { Empty, List, Section } from "../parts"

type Listening = { ports: { number: number; command: string }[]; more: boolean }
type Previews = {
  /** Not if the server uses a domain. */
  available: boolean
  /** What this browser shows, all of one sandbox. */
  open: { id: string; sandboxId: string; port: number }[]
}

export function Ports({ sandbox }: { sandbox: Sandbox }) {
  const path = `/sandboxes/${sandbox.id}`
  const { data, error } = useApi<Listening>(`${path}/ports`)
  const previews = useApi<Previews>("/previews").data
  const [asks, setAsks] = useState<number>()
  /** Only if the browser didn't let us open a tab. */
  const [link, setLink] = useState<string>()
  const own = previews?.open.filter(({ sandboxId }) => sandboxId === sandbox.id) ?? []
  const show = useChange(
    async (port: number) => {
      // Before anything else, because browsers only allow it right after a click.
      const tab = window.open("", "_blank")
      try {
        const { url } = await request<{ url: string }>("POST", `${path}/previews`, { port })
        if (!tab) return setLink(url)
        tab.opener = null
        tab.location.replace(url)
      } catch (error) {
        tab?.close()
        throw error
      }
    },
    { done: () => setAsks(undefined) },
  )
  const close = useChange((id: string) => request("DELETE", `/previews/${id}`))

  const listed = data?.ports ?? []
  const waiting = own.filter(({ port }) => !listed.some(({ number }) => number === port))
  const rows = [
    ...listed.map(({ number, command }) => ({ number, program: command ? <Code>{command}</Code> : <Dimmed>Unknown</Dimmed> })),
    ...waiting.map(({ port }) => ({ number: port, program: <Dimmed>Nothing answers here now. The preview keeps trying.</Dimmed> })),
  ].sort((a, b) => a.number - b.number)
  return (
    <Section
      title="Ports"
      about="Programs in this sandbox that wait for connections, such as a development server. Only you can see this list, and only you can open a preview."
    >
      {error ? (
        <Text size="sm">{error.message}</Text>
      ) : !data ? (
        <Loader size="xs" aria-label="Looking for ports" />
      ) : rows.length === 0 ? (
        <Empty>No program waits for connections right now.</Empty>
      ) : (
        <List head={["Port", "Program", ""]}>
          {rows.map(({ number, program }) => {
            const preview = own.find(({ port }) => port === number)
            return (
              <Table.Tr key={number}>
                <Table.Td w={80}>{number}</Table.Td>
                <Table.Td style={{ overflowWrap: "anywhere" }}>{program}</Table.Td>
                <Table.Td>
                  {preview ? (
                    <Group gap="xs" justify="flex-end">
                      <Badge variant="light" color="green">
                        Open
                      </Badge>
                      <Button size="compact-xs" variant="default" aria-label={`Show port ${number}`} onClick={() => show.mutate(number)}>
                        Show
                      </Button>
                      <Button size="compact-xs" variant="default" aria-label={`Close port ${number}`} onClick={() => close.mutate(preview.id)}>
                        Close
                      </Button>
                    </Group>
                  ) : (
                    previews?.available && (
                      <Group justify="flex-end">
                        <Button size="compact-xs" variant="default" aria-label={`Open port ${number}`} onClick={() => setAsks(number)}>
                          Open
                        </Button>
                      </Group>
                    )
                  )}
                </Table.Td>
              </Table.Tr>
            )
          })}
        </List>
      )}
      {data?.more && (
        <Text size="sm" c="dimmed" mt="sm">
          Only the first {data.ports.length} ports are shown.
        </Text>
      )}
      {previews && !previews.available && (
        <Text size="sm" c="dimmed" mt="sm">
          This server can't show previews, because it uses a domain. Previews would need a second one.
        </Text>
      )}
      {previews?.available && !error && <Other open={setAsks} />}
      {link && (
        <Alert mt="md" title="Your browser didn't open a new tab" withCloseButton onClose={() => setLink(undefined)}>
          <Anchor href={link} target="_blank" rel="noopener noreferrer" onClick={() => setLink(undefined)}>
            Open the preview
          </Anchor>
        </Alert>
      )}
      <Modal opened={asks !== undefined} onClose={() => setAsks(undefined)} title={`Open a preview of port ${asks ?? ""}?`}>
        {asks !== undefined && (
          <Warning
            others={previews?.open.find(({ sandboxId }) => sandboxId !== sandbox.id)?.sandboxId}
            busy={show.isPending}
            open={() => show.mutate(asks)}
            cancel={() => setAsks(undefined)}
          />
        )}
      </Modal>
    </Section>
  )
}

const Dimmed = ({ children }: { children: string }) => (
  <Text span size="sm" c="dimmed">
    {children}
  </Text>
)

/** For a program that isn't listed, for example because it starts later. */
function Other({ open }: { open: (port: number) => void }) {
  const [port, setPort] = useState<string | number>("")
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        if (typeof port !== "number") return
        open(port)
        setPort("")
      }}
    >
      <Group mt="md" gap="xs" align="end">
        <NumberInput
          label="Another port"
          size="xs"
          w={120}
          min={1}
          max={65535}
          clampBehavior="strict"
          allowDecimal={false}
          allowNegative={false}
          hideControls
          value={port}
          onChange={setPort}
        />
        <Button type="submit" size="xs" variant="default" disabled={typeof port !== "number"}>
          Open
        </Button>
      </Group>
    </form>
  )
}

function Warning(props: { others: string | undefined; busy: boolean; open: () => void; cancel: () => void }) {
  const other = useApi<Sandbox>(props.others && `/sandboxes/${props.others}`).data
  const live = useWebSockets()
  return (
    <Stack>
      <Text fw={500}>A preview can reach devices in your home network more easily than a website can.</Text>
      <Points size="sm" spacing="xs">
        <Points.Item>Only open it if you trust the code in this sandbox that far.</Points.Item>
        <Points.Item>It shows whatever answers on this port, now or later.</Points.Item>
        <Points.Item>The server passes it on, so whoever runs it could read along. Nothing is recorded.</Points.Item>
        <Points.Item>Don't enter a password there that you use anywhere else, also not the one for this server.</Points.Item>
        {location.protocol === "https:" && (
          <Points.Item>Your browser may warn you about its certificate once more, because it has an address of its own.</Points.Item>
        )}
      </Points>
      {props.others && (
        <Alert color="yellow" title={`This closes your previews of ${other?.name ?? "another sandbox"}`}>
          Close their tabs yourself first. An old tab could read what the new preview stores in your browser.
        </Alert>
      )}
      {live === false && (
        <Alert color="yellow" title="Pages may not update by themselves">
          This browser refuses WebSockets to this server. Reload the preview to see changes.
        </Alert>
      )}
      <Group justify="flex-end">
        <Button variant="default" onClick={props.cancel}>
          Cancel
        </Button>
        <Button loading={props.busy} onClick={props.open}>
          Open preview
        </Button>
      </Group>
    </Stack>
  )
}

/** Whether the browser allows them here. Older versions of Safari may refuse, if the server's
 * certificate was only accepted in a warning. Nothing until that is known. */
function useWebSockets() {
  const [works, setWorks] = useState<boolean>()
  useEffect(() => {
    let socket: WebSocket | undefined
    try {
      socket = new WebSocket(`${location.origin.replace(/^http/, "ws")}/api/previews/web-socket`)
      socket.onopen = () => setWorks(true)
      socket.onerror = () => setWorks((known) => known ?? false)
    } catch {
      setWorks(false)
    }
    return () => {
      if (!socket) return
      socket.onopen = socket.onerror = null
      socket.close()
    }
  }, [])
  return works
}
