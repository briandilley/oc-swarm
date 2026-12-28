import { Alert, Button, Group, List, Stack, Switch, Text } from "@mantine/core"

import { request, type UnencryptedPhones, useApi, useChange } from "../api"
import { confirm, Section, Setting } from "../parts"

/** For administrators, among the other settings for phones. Shows nothing if the swarm has a domain. */
export function AllowUnencrypted() {
  const path = "/phones/unencrypted"
  const shown = useApi<UnencryptedPhones | null>(path).data
  const turn = useChange((on: boolean) => request("PATCH", path, { on }))
  if (!shown) return null
  const { on, phones } = shown
  const ask = () =>
    on
      ? confirm({
          title: "Stop phones without encryption?",
          text: `${
            phones === 0 ? "Nobody has one right now." : phones === 1 ? "This signs out one phone at once." : `This signs out ${phones} phones at once.`
          } Phones with the certificate stay signed in.`,
          action: "Stop them",
          run: () => turn.mutate(false),
        })
      : confirm({
          title: "Allow phones without encryption?",
          text: <Warning />,
          action: "Allow them",
          run: () => turn.mutate(true),
        })
  return (
    <Setting
      title="Allow phones without encryption"
      about="They need no certificate then. But anyone in the same network can read all they send and get, and use the swarm as that person."
    >
      <Switch aria-label="Allow phones without encryption" checked={on} disabled={turn.isPending} onChange={ask} />
    </Setting>
  )
}

const Warning = () => (
  <>
    Anyone in the same network can then:
    <List size="sm" my="xs">
      <List.Item>Read what these phones send and get: their sign-in, all conversations, and what agents write</List.Item>
      <List.Item>Start agents as that person, with that sign-in</List.Item>
    </List>
    If the phone is in another network, it may send its sign-in to a stranger's device there. These phones get no notifications.
    The certificate avoids all of this and takes a few minutes for each phone.
  </>
)

/** For everyone, below the way with the certificate. */
export function AddUnencrypted({ touch, disabled, make }: {
  touch: boolean
  disabled: boolean
  make: (onThisPhone: boolean) => void
}) {
  return (
    <Section title="Or connect without encryption" about="An administrator allowed this. It needs no certificate, so you can leave out step 1.">
      <Stack>
        <Alert color="red" title="Others in your network can read along">
          <Text size="sm">
            Anyone in the same network can read all your conversations and use the swarm as you. In another network, the phone may
            send its sign-in to a stranger's device. It gets no notifications.
          </Text>
        </Alert>
        <Group>
          {touch && (
            <Button variant="default" disabled={disabled} onClick={() => make(true)}>
              Add this phone without encryption
            </Button>
          )}
          <Button variant="default" disabled={disabled} onClick={() => make(false)}>
            Show a QR code without encryption
          </Button>
        </Group>
      </Stack>
    </Section>
  )
}
