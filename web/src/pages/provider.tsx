import { Alert, Button, Checkbox, Code, CopyButton, Group, List, PasswordInput, Stack, Text, Textarea, TextInput } from "@mantine/core"
import { modals } from "@mantine/modals"
import { useState } from "react"

import { request, type SignInProvider, useApi, useChange } from "../api"
import { confirm, Facts, Loaded, openForm, Page, Section, Setting, When } from "../parts"

/** How long before the end of a certificate the page says so. */
const WARN_DAYS = 30

type Shown = { returnsTo: string; provider: SignInProvider | null }

/** The one service where people can sign in too, such as Authentik. */
export function SignInProviderPage() {
  const shown = useApi<Shown>("/sign-in-provider")
  return (
    <Page
      title="Sign-in provider"
      up={[{ to: "/people", label: "People" }]}
      about="People can sign in here with an account at a service that you already have, such as Authentik, Keycloak or Authelia. It has to support OpenID Connect."
    >
      <Loaded query={shown}>
        {({ returnsTo, provider }) => (
          <>
            {provider ? <Connected provider={provider} returnsTo={returnsTo} /> : <Connect returnsTo={returnsTo} />}
            <Section title="What it does, and what it doesn't">
              <List size="sm" spacing="xs">
                <List.Item>It only says who someone is. It adds nobody, and decides no roles, groups or access.</List.Item>
                <List.Item>
                  Everyone links their own account, under "How you sign in" or with a sign-in link. Email addresses never
                  link anything.
                </List.Item>
                <List.Item>
                  Whoever is removed there can't sign in with it any more, but stays signed in here. To end that, remove
                  them under "People" too.
                </List.Item>
                <List.Item>
                  Passwords and passkeys stay, and work without it. One administrator always has to have one, for when
                  the provider doesn't work.
                </List.Item>
              </List>
            </Section>
          </>
        )}
      </Loaded>
    </Page>
  )
}

function Connect({ returnsTo }: { returnsTo: string }) {
  return (
    <>
      <Section title="1. Add the swarm at the provider" about="Create an application or client for the swarm there, with a client secret. Enter this address as the redirect address, exactly like this:">
        <ReturnsTo address={returnsTo} />
        <Text size="sm" c="dimmed" mt="sm">
          At Authentik, also choose a signing key. Without one, the swarm can't check who signed.
        </Text>
      </Section>
      <Section title="2. Connect it here">
        <Form provider={null} />
      </Section>
    </>
  )
}

/** To copy, because one other letter is enough for the provider to refuse everyone. */
const ReturnsTo = ({ address }: { address: string }) => (
  <Group gap="xs" align="center">
    <Code style={{ overflowWrap: "anywhere" }}>{address}</Code>
    <CopyButton value={address}>
      {({ copied, copy }) => (
        <Button size="compact-xs" variant="subtle" onClick={copy} aria-label="Copy the redirect address">
          {copied ? "Copied" : "Copy"}
        </Button>
      )}
    </CopyButton>
  </Group>
)

function Connected({ provider, returnsTo }: { provider: SignInProvider; returnsTo: string }) {
  const { name, onlyWayFor } = provider
  const remove = useChange(() => request("DELETE", "/sign-in-provider", { losing: onlyWayFor.map(({ id }) => id) }))
  return (
    <>
      <Notes provider={provider} returnsTo={returnsTo} />
      <Section
        title={name}
        action={
          <Button size="xs" variant="default" onClick={() => openForm(`Change ${name}`, <Form provider={provider} />)}>
            Change
          </Button>
        }
      >
        <Facts
          facts={[
            ["Address", <Text inherit style={{ overflowWrap: "anywhere" }}>{provider.address}</Text>],
            ["Client ID", <Text inherit style={{ overflowWrap: "anywhere" }}>{provider.clientId}</Text>],
            ["Client secret", provider.hasSecret ? "Saved. Nobody can see it here." : "Missing"],
            ["Certificate", provider.certificateEnds ? <>Your own, until <When at={provider.certificateEnds} /></> : "One that everyone trusts"],
            ["Redirect address", <ReturnsTo address={returnsTo} />],
          ]}
        />
        <Setting
          title="Remove"
          about="Nobody can sign in with it any more, all links to accounts there end, and everyone who came through it is signed out."
        >
          <Button
            size="xs"
            color="red"
            variant="light"
            loading={remove.isPending}
            onClick={() =>
              confirm({
                title: `Remove ${name}?`,
                text: (
                  <>
                    {onlyWayFor.length > 0 && (
                      <>
                        <strong>{onlyWayFor.map(({ username }) => username).join(", ")}</strong> can't sign in without it,
                        and will need a new sign-in link from you.{" "}
                      </>
                    )}
                    If you connect it again, everyone has to link their account again. Nothing changes at {name}.
                  </>
                ),
                action: "Remove",
                run: remove.mutate,
              })
            }
          >
            Remove
          </Button>
        </Setting>
      </Section>
    </>
  )
}

/** What an administrator should know or do. */
function Notes({ provider, returnsTo }: { provider: SignInProvider; returnsTo: string }) {
  const { name, certificateEnds } = provider
  const left = certificateEnds ? new Date(certificateEnds).getTime() - Date.now() : Infinity
  return (
    <>
      {!provider.hasSecret && (
        <Alert color="red" title="The client secret is missing">
          Nobody can sign in with {name}. The server's encryption key was replaced, and the secret was lost with it. Press
          "Change" and enter it again. All linked accounts are still there.
        </Alert>
      )}
      {provider.returnedTo && (
        <Alert color="yellow" title="The server has another address now">
          <Stack gap="xs" align="flex-start">
            <Text size="sm" style={{ overflowWrap: "anywhere" }}>
              {name} may still send people to <Code>{provider.returnedTo}</Code>. Enter this redirect address there instead:
            </Text>
            <ReturnsTo address={returnsTo} />
            <Text size="sm">Then press "Change" here and save, so that this message goes away.</Text>
          </Stack>
        </Alert>
      )}
      {certificateEnds && left < WARN_DAYS * 24 * 60 * 60 * 1000 && (
        <Alert color={left > 0 ? "yellow" : "red"} title={left > 0 ? "The certificate ends soon" : "The certificate has ended"}>
          {left > 0 ? "It counts until" : "It counted until"} <When at={certificateEnds} />.{" "}
          {left > 0 ? "After that, people may not be able to" : "People may not be able to"} sign in with {name}. Press
          "Change" and paste the new certificate. You can paste both, one below the other, until the provider has the new
          one.
        </Alert>
      )}
      {provider.lastProblem && provider.lastProblemAt && (
        <Alert color="yellow" title="Someone couldn't sign in with it">
          <Text size="sm">{provider.lastProblem}</Text>
          <Text size="sm" c="dimmed" mt={4}>
            <When at={provider.lastProblemAt} />
          </Text>
        </Alert>
      )}
      {provider.saysWhen === false && (
        <Alert color="blue" title={`${name} doesn't say when it last asked someone who they are`}>
          So people who can only sign in with {name} may be able to change how they sign in here without entering their
          password again, if {name} doesn't ask for it.
        </Alert>
      )}
    </>
  )
}

/** Connects a provider, or changes the one that is there. */
function Form({ provider }: { provider: SignInProvider | null }) {
  const [name, setName] = useState(provider?.name ?? "")
  const [address, setAddress] = useState(provider?.address ?? "")
  const [clientId, setClientId] = useState(provider?.clientId ?? "")
  const [clientSecret, setClientSecret] = useState("")
  const [certificate, setCertificate] = useState("")
  const [without, setWithout] = useState(false)
  const own = provider?.certificateEnds != null
  const save = useChange(
    () =>
      request(provider ? "PATCH" : "POST", "/sign-in-provider", {
        name,
        address,
        clientId,
        ...(clientSecret && { clientSecret }),
        // Without this, the server keeps the one that it has.
        ...((certificate.trim() || without) && { certificate: without ? "" : certificate }),
      }),
    { quiet: true, done: () => modals.closeAll() },
  )
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate()
      }}
    >
      <Stack maw={560}>
        <TextInput
          label="Name"
          description={'People see it on the button, such as "Sign in with Authentik"'}
          value={name}
          onChange={(event) => setName(event.currentTarget.value)}
          required
          withAsterisk={false}
          maxLength={60}
          autoComplete="off"
        />
        <TextInput
          label="Address"
          description={
            provider
              ? "Another address is another provider. To change it, remove this one first."
              : "Many providers call it the issuer. It starts with https://."
          }
          value={address}
          onChange={(event) => setAddress(event.currentTarget.value)}
          disabled={provider !== null}
          required
          withAsterisk={false}
          inputMode="url"
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
        />
        <TextInput
          label="Client ID"
          value={clientId}
          onChange={(event) => setClientId(event.currentTarget.value)}
          required
          withAsterisk={false}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
        />
        <PasswordInput
          label="Client secret"
          description={provider?.hasSecret ? "Leave it empty to keep the saved one" : undefined}
          value={clientSecret}
          onChange={(event) => setClientSecret(event.currentTarget.value)}
          required={!provider?.hasSecret}
          withAsterisk={false}
          // Not a password of this site, so browsers shouldn't offer or save one.
          autoComplete="new-password"
        />
        <Textarea
          label="Certificate (optional)"
          description={
            own
              ? "Leave it empty to keep the saved one"
              : "Only if browsers warn about the provider's address. Paste its certificate as text, or the one of the authority that made it."
          }
          placeholder="-----BEGIN CERTIFICATE-----"
          value={certificate}
          onChange={(event) => setCertificate(event.currentTarget.value)}
          disabled={without}
          autosize
          minRows={3}
          maxRows={8}
          autoComplete="off"
          spellCheck={false}
          styles={{ input: { fontFamily: "monospace" } }}
        />
        {own && (
          <Checkbox
            label="Don't use a certificate of its own any more"
            checked={without}
            onChange={(event) => setWithout(event.currentTarget.checked)}
          />
        )}
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            {provider ? "Save" : "Connect"}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}
