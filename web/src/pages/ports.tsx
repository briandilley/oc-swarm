import { Alert, Anchor, Badge, Button, Code, Group, List as Points, Loader, Modal, NumberInput, Stack, Table, Text } from "@mantine/core"
import { useEffect, useState } from "react"

import { client, request, type Sandbox, useApi, useChange } from "../api"
import { Empty, List, Section } from "../parts"
import { ShareButton, type Shared } from "./shared-previews"

export type Listening = { ports: { number: number; command: string }[]; more: boolean }
export type Previews = {
  /** Not if the server uses a domain, unless previews have a name too. */
  available: boolean
  /** That name, and the server's ports for previews. */
  named?: Named
  /** What this browser shows, all of one sandbox. It has arrived in a tab, or is embedded next to a session. */
  open: { id: string; sandboxId: string; port: number; arrived: boolean; embedded: boolean }[]
}
type Named = { name: string; ports: number[] }
export type Opened = { id: string; url: string }

/** How long a browser may take to get to a preview, in milliseconds. */
export const PATIENCE = 10_000

export function Ports({ sandbox }: { sandbox: Sandbox }) {
  const path = `/sandboxes/${sandbox.id}`
  const { data, error } = useApi<Listening>(`${path}/ports`)
  const all = useApi<Previews>("/previews")
  const previews = all.data
  const elsewhere = useShownElsewhere()
  const [asks, setAsks] = useState<number>()
  const tabs = useTabs({ path: `/sandboxes/${sandbox.id}/previews`, sandbox: sandbox.id }, () => setAsks(undefined))
  const { show } = tabs
  const own = previews?.open.filter(({ sandboxId }) => sandboxId === sandbox.id) ?? []
  const close = useChange((id: string) => request("DELETE", `/previews/${id}`))

  const shared = useApi<Shared[]>("/shared-previews").data?.filter(({ sandboxId }) => sandboxId === sandbox.id) ?? []

  const listed = data?.ports ?? []
  const waiting = [...new Set([...own, ...shared].map(({ port }) => port))].filter((port) => !listed.some(({ number }) => number === port))
  const rows = [
    ...listed.map(({ number, command }) => ({ number, program: command ? <Code>{command}</Code> : <Dimmed>Unknown</Dimmed> })),
    ...waiting.map((port) => ({ number: port, program: <Dimmed>Nothing answers here now. The preview keeps trying.</Dimmed> })),
  ].sort((a, b) => a.number - b.number)
  return (
    <Section
      title="Ports"
      about="Programs in this sandbox that wait for connections, such as a development server. Only you can see this list, and only you can open a preview, unless you share it."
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
                      <ShareButton sandbox={sandbox.id} port={number} />
                      <Button size="compact-xs" variant="default" aria-label={`Show port ${number}`} onClick={() => show.mutate(number)}>
                        Show
                      </Button>
                      <Button size="compact-xs" variant="default" aria-label={`Close port ${number}`} onClick={() => close.mutate(preview.id)}>
                        Close
                      </Button>
                    </Group>
                  ) : (
                    previews?.available && (
                      <Group gap="xs" justify="flex-end">
                        <ShareButton sandbox={sandbox.id} port={number} />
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
          This server can't show previews yet, because it has a domain and they need another one. An administrator sets SWARM_PREVIEW_NAME, as the guide about domains says. In OpenCode, /swarm-ports works without it.
        </Text>
      )}
      {previews?.available && !error && <Other open={setAsks} />}
      {previews && <TabTrouble tabs={tabs} previews={previews} mt="md" />}
      <Modal opened={asks !== undefined} onClose={() => setAsks(undefined)} title={`Open a preview of port ${asks ?? ""}?`}>
        {asks !== undefined && (
          <Warning
            named={previews?.named !== undefined}
            others={otherShown(sandbox.id, all, elsewhere)}
            busy={show.isPending}
            open={() => show.mutate(asks)}
            cancel={() => setAsks(undefined)}
          />
        )}
      </Modal>
    </Section>
  )
}

const CHANNEL = "previews"

/** Tells the swarm's other pages in this browser which sandbox it shows now. Those of others are closed. */
export function tellShown(sandbox: string) {
  const channel = new BroadcastChannel(CHANNEL)
  channel.postMessage(sandbox)
  channel.close()
}

/** Which sandbox another page showed last, and when. What this page knows about previews is from before that, so it
 * asks again. */
export function useShownElsewhere() {
  const [shown, setShown] = useState<{ sandbox: string; at: number }>()
  useEffect(() => {
    const channel = new BroadcastChannel(CHANNEL)
    channel.onmessage = ({ data }) => {
      setShown({ sandbox: String(data), at: Date.now() })
      client.invalidateQueries({ queryKey: ["/previews"] })
    }
    return () => channel.close()
  }, [])
  return shown
}

/** The other sandbox whose previews close if this one shows any. */
export function otherShown(sandbox: string | undefined, previews: { data: Previews | undefined; dataUpdatedAt: number }, elsewhere: ReturnType<typeof useShownElsewhere>) {
  const known = previews.data?.open.find(({ sandboxId }) => sandboxId !== sandbox)?.sandboxId
  const isNews = elsewhere && elsewhere.sandbox !== sandbox && previews.dataUpdatedAt <= elsewhere.at
  return known ?? (isNews ? elsewhere.sandbox : undefined)
}

/** Opens previews of a sandbox in tabs. */
export function useTabs({ path, sandbox }: { path: string; sandbox: string }, done?: () => void) {
  /** Only if the browser didn't let us open a tab. */
  const [link, setLink] = useState<Opened>()
  const [opened, setOpened] = useState<Opened>()
  const show = useChange(
    async (port: number) => {
      // Before anything else, because browsers only allow it right after a click.
      const tab = window.open("", "_blank")
      try {
        const preview = await request<Opened>("POST", path, { port })
        tellShown(sandbox)
        if (!tab) return setLink(preview)
        tab.opener = null
        tab.location.replace(preview.url)
        setOpened(preview)
      } catch (error) {
        tab?.close()
        throw error
      }
    },
    done ? { done } : {},
  )
  return { show, link, setLink, opened, setOpened }
}

/** What to do if a tab doesn't open, or the browser doesn't get to the preview in there. */
export function TabTrouble(props: { tabs: ReturnType<typeof useTabs>; previews: Pick<Previews, "open"> & { named?: Named | undefined } } & Spacing) {
  const { tabs, previews, ...spacing } = props
  const { link, setLink, opened, setOpened } = tabs
  return (
    <>
      {link && (
        <Alert {...spacing} title="Your browser didn't open a new tab" withCloseButton onClose={() => setLink(undefined)}>
          <Anchor
            href={link.url}
            target="_blank"
            rel="noopener noreferrer"
            onClick={() => {
              setLink(undefined)
              setOpened(link)
            }}
          >
            Open the preview
          </Anchor>
        </Alert>
      )}
      {previews.named && opened && <Unreachable key={opened.url} opened={opened} open={previews.open} spacing={spacing} {...previews.named} />}
    </>
  )
}
type Spacing = { m?: string; mt?: string }

const Dimmed = ({ children }: { children: string }) => (
  <Text span size="sm" c="dimmed">
    {children}
  </Text>
)

/** Says so if the browser doesn't get to a preview. Its tab only has the browser's own error then. */
function Unreachable({ opened, open, spacing, name, ports }: { opened: Opened; open: Previews["open"]; spacing: Spacing } & Named) {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(async () => {
      // What the page knows may be from before the browser got there.
      const now = await request<Previews>("GET", "/previews").catch(() => undefined)
      setLate(now?.open.some(({ id, arrived }) => id === opened.id && !arrived) ?? false)
    }, PATIENCE)
    return () => clearTimeout(timer)
  }, [opened.id])
  if (!late || !open.some(({ id, arrived }) => id === opened.id && !arrived)) return
  return (
    <Alert {...spacing} color="yellow" title="Your browser didn't get to the preview">
      Nothing arrived at {new URL(opened.url).origin}. An administrator can check that {name} leads to this server, and that the proxy and the firewall
      let the ports {ports[0]} to {ports.at(-1)} through.
    </Alert>
  )
}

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

export function Warning(props: {
  embedded?: boolean
  /** Who shares it, if someone else does. */
  by?: string
  named: boolean
  others: string | undefined
  busy: boolean
  open: () => void
  cancel?: () => void
}) {
  const other = useApi<Sandbox>(props.others && `/sandboxes/${props.others}`).data
  const live = useWebSockets()
  return (
    <Stack>
      <Text fw={500}>A preview can reach devices in your home network more easily than a website can.</Text>
      <Points size="sm" spacing="xs">
        <Points.Item>
          {props.by ? `Only open it if you trust ${props.by} and the code in their sandbox that far.` : "Only open it if you trust the code in this sandbox that far."}
        </Points.Item>
        {props.by && (
          <Points.Item>
            It is {props.by}'s real running site. What you submit, change or delete there happens in their sandbox, and they can see it.
          </Points.Item>
        )}
        <Points.Item>It shows whatever answers on this port, now or later.</Points.Item>
        <Points.Item>The server passes it on, so whoever runs it could read along. Nothing is recorded.</Points.Item>
        <Points.Item>Don't enter a password there that you use anywhere else, also not the one for this server.</Points.Item>
        {props.embedded && (
          <Points.Item>
            Shortly after you click in it, it can take over your keyboard. So look where your text appears before you write something private to the agent.
          </Points.Item>
        )}
        {location.protocol === "https:" && !props.named && (
          <Points.Item>
            Your browser may warn you about its certificate once more, because it has an address of its own.
            {props.embedded && " It can only do that in a tab, so open the preview in one if it doesn't show here."}
          </Points.Item>
        )}
      </Points>
      {props.others && (
        <Alert color="yellow" title={`This closes your previews of ${other?.name ?? "another sandbox"}`}>
          Close their tabs yourself first. An old tab could read what the new preview stores in your browser.
        </Alert>
      )}
      {live === false && (
        <Alert color="yellow" title="Pages may not update by themselves">
          WebSockets don't get through to this server. This browser refuses them, or a proxy on the way does. Reload the preview to see changes.
        </Alert>
      )}
      <Group justify="flex-end">
        {props.cancel && (
          <Button variant="default" onClick={props.cancel}>
            Cancel
          </Button>
        )}
        <Button loading={props.busy} onClick={props.open}>
          Open preview
        </Button>
      </Group>
    </Stack>
  )
}

/** Whether they work here. Older versions of Safari may refuse, if the server's certificate was only
 * accepted in a warning, and a proxy may not pass them on. Nothing until that is known. */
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
