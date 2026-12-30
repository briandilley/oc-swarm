import { Button, Menu, Stack, Text } from "@mantine/core"
import { modals } from "@mantine/modals"
import { IconCheck, IconChevronDown } from "@tabler/icons-react"
import { useState } from "react"
import { Link } from "react-router"

import {
  aboutPart,
  ASKS,
  KEEP_ASKING,
  LET_IT,
  onceRead,
  type Read,
  type Warning,
  WITHOUT_ASKING,
} from "../../plugin/src/without-asking"
import { type OpenSession, request, useChange } from "./api"

export function Warnings({ all }: { all: Warning[] }) {
  return (
    <Stack gap="xs">
      {all.map((one) => (
        <Text key={one.part} size="sm">
          {aboutPart(one) && <b>{aboutPart(one)}: </b>}
          {one.text}
        </Text>
      ))}
    </Stack>
  )
}

/** Whether they want it after they have read this. Enter alone changes nothing. */
const confirmed = (unread: Warning[], title: string) =>
  new Promise<boolean>((resolve) =>
    modals.openConfirmModal({
      title,
      size: "lg",
      children: <Warnings all={unread} />,
      labels: { confirm: WITHOUT_ASKING, cancel: KEEP_ASKING },
      cancelProps: { "data-autofocus": true },
      onConfirm: () => resolve(true),
      // Also after the one above, which counts first.
      onClose: () => resolve(false),
    }),
  )

/** Sends a choice, once the person has read what they still have to. */
export const askOnce = <T extends object>(title: string, send: (read: Read[]) => Promise<T | { unread: Warning[] }>) =>
  onceRead(send, (unread) => confirmed(unread, title))

/** Changes how an agent works, from the next command on. */
export const useHowToWork = (session: { id: string }) =>
  useChange((withoutAsking: boolean) =>
    askOnce(LET_IT, (read) =>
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
    { on: true, label: WITHOUT_ASKING, about: mayWorkWithoutAsking ? session.withoutAskingMeans : asksBecause },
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
