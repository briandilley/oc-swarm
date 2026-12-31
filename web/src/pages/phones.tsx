import { Alert, Button, Code, Group, List, Stack, Text, TextInput } from "@mantine/core"
import { useMediaQuery } from "@mantine/hooks"
import { useState } from "react"
import { Link } from "react-router"

import { type PhoneCertificate, type PhoneCode, type PhonesState, request, type ShownPhoneCode, type Status, useApi, useChange } from "../api"
import { NotFound, Page, Section } from "../parts"
import { NotTrusted, TrustCertificate } from "./phone-certificate"
import { PhoneWaits } from "./phone-waits"
import { QrCode } from "./qr-code"
import { Card } from "./sign-in"
import { AddUnencrypted } from "./unencrypted-phones"

/** Raise it together with `PAGE` in `crates/server/src/devices.rs` when a phone can do more, and say so in the list below. */
const PAGE = 10

type Wanted = { onThisPhone: boolean; unencrypted: boolean }

/** Where someone adds a phone with OpenCode Mobile. Only there if the server has what that needs. */
export function AddPhone({ status }: { status: Status }) {
  const [code, setCode] = useState<PhoneCode & Wanted>()
  const touch = useMediaQuery("(pointer: coarse)")
  const phones = useApi<PhonesState>("/phones", 10)
  const certificate = phones.data?.certificate
  const make = useChange(
    async (wanted: Wanted) => ({ ...(await request<PhoneCode>("POST", "/phones/code", { ...wanted, page: PAGE })), ...wanted }),
    { quiet: true, done: setCode },
  )
  if (!status.phones) return <NotFound />
  const makeOne = (onThisPhone: boolean) => (
    <Button
      variant={onThisPhone === !!touch ? "filled" : "default"}
      loading={make.isPending && !make.variables.unencrypted && make.variables.onThisPhone === onThisPhone}
      disabled={make.isPending}
      onClick={() => make.mutate({ onThisPhone, unencrypted: false })}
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
      {!code && certificate && <TrustCertificate certificate={certificate} touch={!!touch} />}
      {make.error && (
        <Alert color="red" role="alert">
          {make.error.message}
        </Alert>
      )}
      {code ? (
        <Added
          key={code.id}
          code={code}
          username={status.user!.username}
          certificate={certificate}
          again={() => setCode(undefined)}
        />
      ) : (
        <Section
          title={certificate ? "2. Connect OpenCode Mobile" : "Connect OpenCode Mobile"}
          about="Install the app on the phone first."
        >
          <Stack>
            <div>
              <Text size="sm">Whoever has the phone unlocked can then, as you:</Text>
              <List size="sm" mt={4}>
                <List.Item>Read all your sessions, including what agents did and wrote</List.Item>
                <List.Item>Start agents on your machines, tell them what to do, and stop them</List.Item>
                <List.Item>Allow what agents ask before they do it, such as running a command</List.Item>
                <List.Item>
                  Use your GitHub accounts: start from every repository that they reach, and work in sandboxes that have their login
                </List.Item>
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
      {!code && phones.data?.unencrypted && (
        <AddUnencrypted
          touch={!!touch}
          disabled={make.isPending}
          make={(onThisPhone) => make.mutate({ onThisPhone, unencrypted: true })}
        />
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
function Added({ code, username, certificate, again }: {
  code: PhoneCode & Wanted
  username: string
  certificate: PhoneCertificate | null | undefined
  again: () => void
}) {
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
    return (
      <Ended
        color="green"
        title="Your phone is added"
        text={`Go back to OpenCode Mobile. It continues by itself.${
          code.unencrypted
            ? ""
            : " To hear when an agent asks something, is done or has worked for hours, allow notifications when an Android phone asks. On an iPhone, tap the gear, then Notifications, and turn on Allow Notifications."
        }`}
        again={again}
      />
    )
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
  const parts = [["code", code.code], ...code.urls.map((url) => ["url", url]), ["name", code.name]] as [string, string][]
  const notTrusted = certificate && shown.data?.id === code.id && shown.data.refusedCertificate && <NotTrusted certificate={certificate} />
  const link = `opencode-ios://pair?${parts.map(([key, value]) => `${key}=${encodeURIComponent(value)}`).join("&")}`
  if (code.onThisPhone)
    return (
      <Section title="Open the app" about={`The phone gets the sessions of ${username}. This works once, for five minutes.`}>
        <Stack align="flex-start">
          {notTrusted}
          <Button component="a" href={link}>
            Open OpenCode Mobile
          </Button>
        </Stack>
      </Section>
    )
  return (
    <Section title="Scan this with the app" about="It works once, for five minutes. Don't show it to anyone.">
      <Group align="flex-start" gap="xl">
        <QrCode text={JSON.stringify(offer)} label="QR code for OpenCode Mobile" />
        <Stack style={{ flex: "1 1 14rem" }}>
          {notTrusted}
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
            In OpenCode Mobile, tap <strong>Scan Code</strong>, or <strong>Scan Pairing Code</strong> in some versions. If the
            app has a server already, first tap the gear, the card at the top, and <strong>Add Server</strong>. You don't need{" "}
            <Code>opencode pair</Code>, which the app talks about. This page then asks you whether the phone is yours.
          </Text>
          {certificate && (
            <Text size="sm" c="dimmed">
              If an iPhone can't connect at the first try, allow <strong>OpenCode</strong> in Settings, Privacy &amp; Security,
              Local Network, turn off a VPN that it doesn't need for the swarm, and scan again.
            </Text>
          )}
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
