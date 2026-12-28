import { Alert, Anchor, Badge, Button, Code, Group, PasswordInput, Stack, Table, Text } from "@mantine/core"
import { useForm } from "@mantine/form"
import { modals } from "@mantine/modals"
import { notifications } from "@mantine/notifications"
import { useState } from "react"

import { client, type FoundAccount, type OwnAccount, type PasskeySummary, request, type Status, useApi, useChange, type Ways } from "../api"
import { canUsePasskeys, create, prove } from "../passkeys"
import { confirm, Empty, List, Loaded, NameForm, openForm, Page, Section, Setting, When } from "../parts"
import { leave, problemText, useReturned } from "../provider"
import { AccountName, browser, NewPassword, PASSWORD_RULES, WithProvider } from "./sign-in"

/** How someone signs in, which they only change themselves. */
export function WaysToSignIn({ username, status }: { username: string; status: Status }) {
  const { passkeysAt, signInProvider } = status
  const ways = useApi<Ways>("/ways-to-sign-in")
  const removePassword = useChange(() => request("DELETE", "/password"))
  const usable = canUsePasskeys(passkeysAt)
  const returned = useReturned()
  return (
    <Page
      title="How you sign in"
      about="With a passkey, your device, password manager or security key signs you in. There's nothing to remember, and no other site can trick you out of it."
    >
      <Loaded query={ways}>
        {({ password, passkeys, confirmed, account }) => {
          const working = passkeys.filter(({ works }) => works)
          const linked = account !== null && account.linked && account.works
          return (
            <>
              <Returned
                {...returned}
                provider={account?.provider ?? "the sign-in provider"}
                others={password || working.length > 0}
                confirmed={confirmed}
              />
              {!confirmed && (
                <Confirm
                  password={password}
                  passkey={usable && working.length > 0}
                  provider={linked && signInProvider?.at === location.origin ? account.provider : null}
                  elsewhere={(working.length > 0 && passkeysAt) || (linked && signInProvider?.at) || null}
                />
              )}
              <Section
                title="Passkeys"
                action={
                  usable && (
                    <Button size="xs" disabled={!confirmed} onClick={() => openForm("Add a passkey", <Add />)}>
                      Add passkey
                    </Button>
                  )
                }
              >
                <Stack>
                  {!usable && <WhyNot passkeysAt={passkeysAt} />}
                  {passkeys.length > 0 ? (
                    <List head={["Name", "Added", "Last used", ""]} minWidth={600}>
                      {passkeys.map((passkey) => (
                        <Passkey
                          key={passkey.id}
                          passkey={passkey}
                          confirmed={confirmed}
                          needed={!password && !linked && working.every(({ id }) => id === passkey.id)}
                        />
                      ))}
                    </List>
                  ) : (
                    usable && <Empty>No passkeys yet.</Empty>
                  )}
                  {!password && !linked && working.length === 1 && (
                    <Text size="sm">Add a passkey on another device or choose a password too, in case you lose the one that works.</Text>
                  )}
                </Stack>
              </Section>
              <Section title="Password">
                <Setting
                  title={password ? "You have a password" : "You have no password"}
                  about={
                    password
                      ? `${
                          working.length > 0
                            ? "You can remove it, because you have a passkey."
                            : linked
                              ? `You can remove it, because you have an account at ${account.provider}.`
                              : "It's your only way to sign in, so you can't remove it."
                        } If you forget it, ask an administrator for a new link.`
                      : "Nobody can guess or steal one. If you can't sign in any more, ask an administrator for a new link."
                  }
                >
                  <Group gap="xs">
                    <Button
                      variant="default"
                      disabled={!confirmed}
                      onClick={() => {
                        const title = password ? "Change your password" : "Choose a password"
                        openForm(title, <ChoosePassword username={username} />)
                      }}
                    >
                      {password ? "Change password" : "Choose a password"}
                    </Button>
                    {password && (working.length > 0 || linked) && (
                      <Button
                        variant="default"
                        disabled={!confirmed}
                        loading={removePassword.isPending}
                        onClick={() =>
                          confirm({
                            title: "Remove your password?",
                            text: `From then on, you only sign in with ${[working.length > 0 && "passkeys", linked && `your account at ${account.provider}`]
                              .filter(Boolean)
                              .join(" or ")}. If you lose that, you need a new link from an administrator.`,
                            action: "Remove password",
                            run: removePassword.mutate,
                          })
                        }
                      >
                        Remove password
                      </Button>
                    )}
                  </Group>
                </Setting>
              </Section>
              {account && (
                <Account
                  account={account}
                  confirmed={confirmed}
                  at={signInProvider?.at ?? null}
                  needed={!password && working.length === 0}
                />
              )}
            </>
          )
        }}
      </Loaded>
    </Page>
  )
}

/** What came of a visit to the sign-in provider. */
function Returned({ problem, account, provider, others, confirmed, forget }: ReturnType<typeof useReturned> & {
  provider: string
  /** Whether they have another way to sign in. */
  others: boolean
  /** Whether the server says so too. Anyone can write an address that does. */
  confirmed: boolean
}) {
  if (account === "found") return <Agree forget={forget} />
  if (account === "confirmed" && confirmed)
    return (
      <Alert color="green" role="status" withCloseButton closeButtonLabel="Close" onClose={forget}>
        You confirmed that it's you. You can change things here for ten minutes.
      </Alert>
    )
  const notAgain = `${provider} didn't show that you signed in again just now, so this doesn't count. ${
    others
      ? "Use your password or a passkey instead."
      : `Sign out at ${provider} first, and then try again. If that doesn't help, ask an administrator for a new sign-in link.`
  }`
  const text = problem === "not-again" ? notAgain : problemText(problem, provider)
  if (!text) return null
  return (
    <Alert color="red" role="alert" withCloseButton closeButtonLabel="Close" onClose={forget}>
      {text}
    </Alert>
  )
}

/** Asks before linking, because someone else may still have been signed in at the provider. */
function Agree({ forget }: { forget: () => void }) {
  const found = useApi<FoundAccount>("/linked-account", 60)
  const link = useChange(() => request("POST", "/linked-account", null), { quiet: true, done: forget })
  return (
    <Section title="Is this your account?">
      <Loaded query={found}>
        {({ provider, name }) => (
          <Stack align="flex-start">
            {link.error && (
              <Alert color="red" role="alert">
                {link.error.message}
              </Alert>
            )}
            <AccountName name={name} />
            <Text size="sm">
              Whoever can sign in with it at {provider} can sign in as you here. If it isn't yours, sign out at {provider}{" "}
              and start again.
            </Text>
            <Group gap="xs">
              <Button loading={link.isPending} onClick={() => link.mutate()}>
                Link this account
              </Button>
              <Button variant="default" onClick={forget}>
                It isn't mine
              </Button>
            </Group>
          </Stack>
        )}
      </Loaded>
    </Section>
  )
}

/** Their account at the sign-in provider, if the server has one. */
function Account({ account, confirmed, at, needed }: {
  account: OwnAccount
  confirmed: boolean
  /** The only address here from where people can go there. */
  at: string | null
  /** They couldn't sign in here any more without it. */
  needed: boolean
}) {
  const { provider, works, linked, name } = account
  const link = useChange(() => leave("/linked-account/start"))
  const unlink = useChange(() => request("DELETE", "/linked-account"))
  return (
    <Section title={`Account at ${provider}`}>
      <Stack>
        {!works && (
          <Alert color="yellow">
            Nobody can sign in with {provider} right now, because the server lost its client secret. An administrator can
            enter it again under "People".
          </Alert>
        )}
        <Setting
          title={linked ? (name ?? "You linked an account") : "You haven't linked an account"}
          about={
            linked
              ? `You can sign in here with it. ${provider} only says who you are, and changes nothing else here.${
                  needed ? " It's your only way to sign in, so you can't unlink it." : ""
                }`
              : `Link yours, and you can sign in here with ${provider}.`
          }
        >
          {linked && !needed && (
            <Button
              variant="default"
              disabled={!confirmed}
              loading={unlink.isPending}
              onClick={() =>
                confirm({
                  title: "Unlink your account?",
                  text: `You can't sign in with it any more, and your other browsers that came through ${provider} are signed out. Your account there stays.`,
                  action: "Unlink",
                  run: unlink.mutate,
                })
              }
            >
              Unlink account
            </Button>
          )}
          {!linked && at === location.origin && (
            <Button variant="default" disabled={!confirmed} loading={link.isPending} onClick={() => link.mutate()}>
              Link account
            </Button>
          )}
        </Setting>
        {!linked && at && at !== location.origin && (
          <Text size="sm">
            To link one, open <Address at={at} />.
          </Text>
        )}
      </Stack>
    </Section>
  )
}

function ChoosePassword({ username }: { username: string }) {
  const form = useForm({ initialValues: { password: "", repeated: "" }, validate: PASSWORD_RULES })
  const save = useChange(({ password }: typeof form.values) => request("PUT", "/password", { password }), {
    quiet: true,
    done: () => {
      modals.closeAll()
      notifications.show({ color: "green", title: "Your password is saved", message: "Your other browsers are signed out." })
    },
  })
  return (
    <form onSubmit={form.onSubmit((values) => save.mutate(values))}>
      <Stack>
        <Text size="sm">
          All your other browsers are signed out, and their terminals end. This browser, your passkeys and your devices
          with OpenCode stay.
        </Text>
        <Text size="sm">
          If someone else may have known your password, also sign out devices that you don't recognize under{" "}
          <Anchor href="/sign-ins" inherit>
            Where you're signed in
          </Anchor>
          , and remove such passkeys.
        </Text>
        {save.error && (
          <Alert color="red" role="alert">
            {save.error.message}
          </Alert>
        )}
        {/* Lets password managers save the username too. */}
        <input type="text" value={username} autoComplete="username" readOnly hidden />
        <NewPassword field={form.getInputProps} />
        <Group justify="flex-end">
          <Button type="submit" loading={save.isPending}>
            Save password
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

/** Keeps whoever finds an open browser from changing anything. */
function Confirm(props: {
  password: boolean
  passkey: boolean
  /** What it's called, if they can confirm there. */
  provider: string | null
  /** Another address of the server, where they have a way to confirm. */
  elsewhere: string | null
}) {
  const [password, setPassword] = useState("")
  const withPassword = useChange(() => request("POST", "/confirm", { password }), {
    quiet: true,
    done: () => setPassword(""),
  })
  const withPasskey = useChange(() => prove("/confirm/passkey"), { quiet: true })
  const withProvider = useChange(() => leave("/confirm/provider/start"), { quiet: true })
  const error = withPassword.error ?? withPasskey.error ?? withProvider.error
  /** Before another try, so that only its problem shows. */
  const start = () => {
    for (const one of [withPassword, withPasskey, withProvider]) one.reset()
  }
  if (!props.password && !props.passkey && !props.provider)
    return (
      <Alert color="yellow" title="You can't change anything here">
        You signed in a while ago, and nothing that you sign in with works at this address.{" "}
        {props.elsewhere && props.elsewhere !== location.origin ? (
          <>
            Open <Address at={props.elsewhere} /> instead, or ask
          </>
        ) : (
          "Ask"
        )}{" "}
        an administrator for a new link.
      </Alert>
    )
  return (
    <Section title="Confirm that it's you" about="You signed in a while ago. After this, you can change things here for ten minutes.">
      <Stack maw={420}>
        {error && (
          <Alert color="red" role="alert">
            {error.message}
          </Alert>
        )}
        {props.passkey && (
          <Button
            variant={props.password ? "default" : "filled"}
            loading={withPasskey.isPending}
            onClick={() => {
              start()
              withPasskey.mutate()
            }}
          >
            Use a passkey
          </Button>
        )}
        {props.provider && (
          <WithProvider
            verb="Confirm with"
            name={props.provider}
            loading={withProvider.isPending}
            onClick={() => {
              start()
              withProvider.mutate()
            }}
          />
        )}
        {props.password && (
          <form
            onSubmit={(event) => {
              event.preventDefault()
              start()
              withPassword.mutate()
            }}
          >
            <Group align="flex-end">
              <PasswordInput
                label="Password"
                required
                withAsterisk={false}
                autoComplete="current-password"
                value={password}
                onChange={(event) => setPassword(event.currentTarget.value)}
                style={{ flex: "1 1 12rem" }}
              />
              <Button type="submit" loading={withPassword.isPending}>
                Confirm
              </Button>
            </Group>
          </form>
        )}
      </Stack>
    </Section>
  )
}

const Address = ({ at }: { at: string }) => (
  <Anchor href={`${at}/ways-to-sign-in`} inherit style={{ overflowWrap: "anywhere" }}>
    {at}
  </Anchor>
)

/** What is missing, instead of a button that would fail. */
function WhyNot({ passkeysAt }: { passkeysAt: string | null }) {
  if (passkeysAt === location.origin)
    return <Alert color="blue">This browser can't use passkeys. Update it, or use another one.</Alert>
  if (passkeysAt)
    return (
      <Alert color="blue" title="Not at this address">
        Passkeys only work at <Address at={passkeysAt} />. Open the server there to add or use one.
      </Alert>
    )
  return (
    <Alert color="blue" title="Passkeys don't work at this server's address yet">
      <Stack gap="xs">
        <Text size="sm">Browsers only allow them if the server has both of these, which an administrator can set up:</Text>
        <Text size="sm">
          1. A name, such as <Code>swarm.example.com</Code>. An address of only numbers isn't enough.
        </Text>
        <Text size="sm">
          2. A certificate for that name that browsers trust. The one that the server makes itself doesn't count, even
          if you accepted it in your browser.
        </Text>
        <Text size="sm">Your password keeps working.</Text>
      </Stack>
    </Alert>
  )
}

function Add() {
  return (
    <NameForm
      label="Name"
      description="Where it is, so that you recognize it later"
      initial={browser(navigator.userAgent)}
      button="Continue"
      save={async (name) => {
        const credential = await create("/passkeys")
        await request("POST", "/passkeys", { name, credential })
        modals.closeAll()
        await client.invalidateQueries()
      }}
    />
  )
}

function Passkey({ passkey, confirmed, needed }: {
  passkey: PasskeySummary
  confirmed: boolean
  /** They couldn't sign in here any more without it, or can't already. */
  needed: boolean
}) {
  const { id, name, serverName, works, createdAt, lastUsedAt } = passkey
  const path = `/passkeys/${id}`
  const remove = useChange(() => request("DELETE", path))
  return (
    <Table.Tr>
      <Table.Td>
        <Text inherit style={{ overflowWrap: "anywhere" }}>
          {name}
        </Text>
        {!works && (
          <Badge variant="light" color="yellow" tt="none">
            Only works at {serverName}
          </Badge>
        )}
      </Table.Td>
      <Table.Td>
        <When at={createdAt} />
      </Table.Td>
      <Table.Td>{lastUsedAt ? <When at={lastUsedAt} /> : "Not yet"}</Table.Td>
      <Table.Td>
        <Group gap="xs" justify="flex-end" wrap="nowrap">
          <Button
            size="xs"
            variant="default"
            disabled={!confirmed}
            aria-label={`Rename ${name}`}
            onClick={() =>
              openForm(
                "Rename passkey",
                <NameForm
                  label="Name"
                  initial={name}
                  button="Save"
                  save={async (name) => {
                    await request("PATCH", path, { name })
                    modals.closeAll()
                    await client.invalidateQueries()
                  }}
                />,
              )
            }
          >
            Rename
          </Button>
          {needed ? (
            <Text size="sm" c="dimmed" maw={180}>
              {works ? "Can't be removed, because it's your only way to sign in" : "Can't be removed before you have a way to sign in here"}
            </Text>
          ) : (
            <Button
              size="xs"
              variant="default"
              disabled={!confirmed}
              loading={remove.isPending}
              aria-label={`Remove ${name}`}
              onClick={() =>
                confirm({
                  title: `Remove ${name}?`,
                  text: (
                    <>
                      Nobody can sign in with it any more. Your device may still offer it until you delete it there too.
                      Browsers that are signed in stay signed in. You can end that under{" "}
                      <Anchor href="/sign-ins" inherit>
                        Where you're signed in
                      </Anchor>
                      .
                    </>
                  ),
                  action: "Remove",
                  run: remove.mutate,
                })
              }
            >
              Remove
            </Button>
          )}
        </Group>
      </Table.Td>
    </Table.Tr>
  )
}
