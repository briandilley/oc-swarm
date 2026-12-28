import { Alert, Button, Group, List, Stack, Text, TextInput } from "@mantine/core"
import { useMediaQuery } from "@mantine/hooks"
import { useState } from "react"
import { Link } from "react-router"
import { encode } from "uqr"

import { type PhoneCode, request, type ShownPhoneCode, type Status, useApi, useChange } from "../api"
import { NotFound, Page, Section } from "../parts"
import { PhoneWaits } from "./phone-waits"
import { Card } from "./sign-in"

/** Where someone adds a phone with OpenCode Mobile. Only there if the server has what that needs. */
export function AddPhone({ status }: { status: Status }) {
  const [code, setCode] = useState<PhoneCode & { onThisPhone: boolean }>()
  const touch = useMediaQuery("(pointer: coarse)")
  const make = useChange(
    async (onThisPhone: boolean) => ({ ...(await request<PhoneCode>("POST", "/phones/code", { onThisPhone })), onThisPhone }),
    { quiet: true, done: setCode },
  )
  if (!status.phones) return <NotFound />
  const makeOne = (onThisPhone: boolean) => (
    <Button
      variant={onThisPhone === !!touch ? "filled" : "default"}
      loading={make.isPending && make.variables === onThisPhone}
      disabled={make.isPending}
      onClick={() => make.mutate(onThisPhone)}
    >
      {onThisPhone ? "Add this phone" : "Show a QR code"}
    </Button>
  )
  return (
    <Page
      title="Add a phone"
      about="In OpenCode Mobile, the swarm looks like one more computer, with your machines and all your sessions. Your own computers can be off."
      up={[{ to: "/sign-ins", label: "Where you're signed in" }]}
    >
      {!code && <PhoneWaits status={status} />}
      {make.error && (
        <Alert color="red" role="alert">
          {make.error.message}
        </Alert>
      )}
      {code ? (
        <Added key={code.id} code={code} username={status.user!.username} again={() => setCode(undefined)} />
      ) : (
        <Section title="Connect OpenCode Mobile" about="Install the app on the phone first.">
          <Stack>
            {status.fingerprint && (
              <Alert color="yellow">
                This server made its certificate itself, which phones don't trust. The app only finds it if the phone was
                told to trust that certificate.
              </Alert>
            )}
            <div>
              <Text size="sm">Whoever has the phone unlocked can then, as you:</Text>
              <List size="sm" mt={4}>
                <List.Item>Read all your sessions, including what agents did and wrote</List.Item>
                <List.Item>Start agents on your machines, tell them what to do, and stop them</List.Item>
                <List.Item>Allow what agents ask before they do it, such as running a command</List.Item>
                <List.Item>Choose which of your AI connections agents use, which can cost you money</List.Item>
              </List>
            </div>
            <Text size="sm" c="dimmed">
              The phone stays signed in until you sign it out, or until it isn't used for 30 days. The app can only be
              one person of a swarm at a time.
            </Text>
            <Group>
              {touch && makeOne(true)}
              {makeOne(false)}
            </Group>
          </Stack>
        </Section>
      )}
    </Page>
  )
}

/** The address that the app asks with a code. The server only takes the code from the app. */
export const PhoneLink = () => (
  <Card
    title="This is for OpenCode Mobile"
    about="A browser can't use this link, and opening it here changed nothing. Scan the QR code with the app instead of the camera."
  />
)

/** One code, until a phone got in with it or nobody can any more. */
function Added(props: { code: PhoneCode & { onThisPhone: boolean }; username: string; again: () => void }) {
  const { code, username, again } = props
  const [name, setName] = useState("")
  const [said, setSaid] = useState<boolean>()
  const shown = useApi<ShownPhoneCode | null>("/phones/code", said === undefined ? 1 : 60)
  const answer = useChange(
    async (yes: boolean) => {
      await request("POST", "/phones/code/answer", { id: code.id, yes, name })
      return yes
    },
    { quiet: true, done: setSaid },
  )
  // What was loaded before is about an earlier code. One made in another window ends this one.
  const loaded = shown.data?.id === code.id ? shown.data.state : shown.isFetchedAfterMount ? "expired" : "unused"
  // The code is used up as soon as the answer arrives, which can show here before the answer's own.
  const known = answer.isPending ? "asking" : loaded
  if (said ?? (known === "used" && code.onThisPhone))
    return <Ended color="green" title="Your phone is added" text="Go back to OpenCode Mobile. It continues by itself. To hear when an agent asks something or is done, tap the gear there, then Notifications, and turn on Allow Notifications." again={again} />
  if (said === false)
    return <Ended color="gray" title="Refused" text="That phone can't get in with this code any more." again={again} />
  if (known === "used" || known === "expired")
    return (
      <Ended
        color="yellow"
        title="This code doesn't work any more"
        text={
          known === "used"
            ? "A phone read it, but it didn't wait any longer for your answer. Make a new code and scan it again."
            : "A code works for five minutes, and only the last one that you made."
        }
        again={again}
      />
    )
  if (known === "asking")
    return (
      <Section title="A phone read your code. Is it yours?">
        <Stack>
          {answer.error && (
            <Alert color="red" role="alert">
              {answer.error.message}
            </Alert>
          )}
          <Text size="sm" role="status">
            It gets the sessions of {username}. Answer now, because the phone only waits for a few seconds. If you didn't just scan the code yourself, refuse.
          </Text>
          <Group>
            <Button loading={answer.isPending && answer.variables} onClick={() => answer.mutate(true)}>
              Yes, it's mine
            </Button>
            <Button variant="default" loading={answer.isPending && !answer.variables} onClick={() => answer.mutate(false)}>
              Refuse
            </Button>
          </Group>
        </Stack>
      </Section>
    )
  const offer = { code: code.code, urls: code.urls, name: code.name }
  // Both apps know this. They would show the plus signs that URLSearchParams has for spaces.
  const parts = Object.entries({ code: code.code, url: code.urls[0]!, name: code.name })
  const link = `opencode-ios://pair?${parts.map(([key, value]) => `${key}=${encodeURIComponent(value)}`).join("&")}`
  if (code.onThisPhone)
    return (
      <Section title="Open the app" about={`The phone gets the sessions of ${username}. This works once, for five minutes.`}>
        <Button component="a" href={link}>
          Open OpenCode Mobile
        </Button>
      </Section>
    )
  return (
    <Section title="Scan this with the app" about="It works once, for five minutes. Don't show it to anyone.">
      <Group align="flex-start" gap="xl">
        <QrCode text={JSON.stringify(offer)} />
        <Stack style={{ flex: "1 1 14rem" }}>
          <TextInput
            label="What you call this phone"
            description="So that you recognize it later. You can leave this empty."
            placeholder="My phone"
            value={name}
            onChange={(event) => setName(event.currentTarget.value)}
            maxLength={60}
            autoComplete="off"
          />
          <Text size="sm">
            In OpenCode Mobile, add a computer and scan the code. This page then asks you whether the phone is yours.
          </Text>
        </Stack>
      </Group>
    </Section>
  )
}

function Ended(props: { color: string; title: string; text: string; again: () => void }) {
  return (
    <Alert color={props.color} title={props.title} role="status">
      <Stack align="flex-start">
        <Text size="sm">{props.text}</Text>
        <Group>
          <Button size="xs" variant="default" component={Link} to="/sign-ins">
            See where you're signed in
          </Button>
          <Button size="xs" variant="subtle" onClick={props.again}>
            {props.color === "green" ? "Add another phone" : "Make a new code"}
          </Button>
        </Group>
      </Stack>
    </Alert>
  )
}

/** Dark on light in dark mode too, because not every camera reads it the other way round. */
function QrCode({ text }: { text: string }) {
  const { size, data } = encode(text, { ecc: "M", border: 4 })
  const dark = data.flatMap((row, y) => row.flatMap((is, x) => (is ? [`M${x} ${y}h1v1h-1z`] : [])))
  return (
    <svg
      role="img"
      aria-label="QR code for OpenCode Mobile"
      viewBox={`0 0 ${size} ${size}`}
      shapeRendering="crispEdges"
      style={{ width: "100%", maxWidth: 300 }}
    >
      <rect width={size} height={size} fill="#fff" />
      <path d={dark.join("")} fill="#000" />
    </svg>
  )
}
