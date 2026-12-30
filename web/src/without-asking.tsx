import { Button, Menu, Stack, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { IconCheck, IconChevronDown } from "@tabler/icons-react"
import { useState } from "react"
import { Link } from "react-router"

import { type OpenSession, request, useChange, type Warning } from "./api"

/** What a part is about. A newer server may have one that this page doesn't know, and its text says enough. */
const ABOUT: Record<string, string> = { network: "Normal network", direct: "Directly on a host" }

export const ASKS = "It asks before each command"

export function Warnings({ all }: { all: Warning[] }) {
  return (
    <Stack gap="xs">
      {all.map(({ part, text }) => (
        <Text key={part} size="sm">
          {ABOUT[part] && <b>{ABOUT[part]}: </b>}
          {text}
        </Text>
      ))}
    </Stack>
  )
}

export const asRead = (all: Warning[]) => all.map(({ part, version }) => ({ part, version }))

/** Whether they want it after they have read this. Enter alone changes nothing. */
const confirmed = (unread: Warning[], title: string) =>
  new Promise<boolean>((resolve) =>
    modals.openConfirmModal({
      title,
      size: "lg",
      children: <Warnings all={unread} />,
      labels: { confirm: "Work without asking", cancel: "Keep asking me" },
      cancelProps: { "data-autofocus": true },
      onConfirm: () => resolve(true),
      // Also after the one above, which counts first.
      onClose: () => resolve(false),
    }),
  )

/**
 * Sends a choice. If the server says that the person still has to read something, they do that first, and only then
 * is it sent again. Returns nothing if they changed their mind.
 */
export async function onceRead<T extends object>(
  title: string,
  send: (read: ReturnType<typeof asRead>) => Promise<T | { unread: Warning[] }>,
): Promise<T | undefined> {
  let read: ReturnType<typeof asRead> = []
  for (;;) {
    const answer = await send(read)
    const unread = "unread" in answer ? (answer.unread as Warning[]) : []
    if (unread.length === 0) return answer as T
    if (!(await confirmed(unread, title))) return
    read = asRead(unread)
  }
}

/** Changes how an agent works, from the next command on. */
export const useHowToWork = (session: { id: string }) =>
  useChange((withoutAsking: boolean) =>
    onceRead("Let this agent work without asking?", (read) =>
      request<{ unread: Warning[] }>("POST", `/sessions/${session.id}/without-asking`, { withoutAsking, read }),
    ),
  )

/** Says how an agent works, and changes that. */
export function HowToWork({ session }: { session: OpenSession }) {
  const { withoutAsking, mayWorkWithoutAsking, asksBecause } = session
  const change = useHowToWork(session)
  const [open, setOpen] = useState(false)
  const choices = [
    { on: false, label: "Ask first", about: ASKS },
    { on: true, label: "Work without asking", about: mayWorkWithoutAsking ? session.withoutAskingMeans : asksBecause },
  ]
  return (
    <div>
      <Menu position="top-start" width={300} opened={open} onChange={setOpen}>
        <Menu.Target>
          <Button
            size="compact-sm"
            variant="subtle"
            color={withoutAsking ? "yellow" : "gray"}
            rightSection={<IconChevronDown size={14} />}
            loading={change.isPending}
            aria-label={`How this agent works: ${withoutAsking ? "without asking" : "asks first"}`}
          >
            {withoutAsking ? "Works without asking" : "Asks first"}
          </Button>
        </Menu.Target>
        <Menu.Dropdown>
          {choices.map(({ on, label, about }) => (
            <Menu.Item
              key={label}
              disabled={on && !mayWorkWithoutAsking}
              aria-current={on === withoutAsking || undefined}
              rightSection={on === withoutAsking && <IconCheck size={16} aria-label="Now" />}
              onClick={() => on !== withoutAsking && change.mutate(on)}
            >
              <Text size="sm">{label}</Text>
              <Text size="xs" c="dimmed">
                {about}
              </Text>
            </Menu.Item>
          ))}
          <Menu.Divider />
          <Menu.Item component={Link} to="/new-sessions">
            Change your default
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
      {asksBecause && !withoutAsking && (
        <Text size="xs" c="dimmed" role="note" px="xs">
          Asks first. {asksBecause}
        </Text>
      )}
    </div>
  )
}
