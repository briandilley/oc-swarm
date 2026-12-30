import { Alert, Anchor, Button, Group, List, Loader, Stack, Text, TextInput, Title } from "@mantine/core"
import { useMutation } from "@tanstack/react-query"
import { type ReactNode, useEffect, useState } from "react"
import { Link, useLocation, useNavigate, useParams } from "react-router"

import { afterSignIn, checkLink, type Finished } from "../../../plugin/src/chatgpt"
import { inList } from "../../../plugin/src/computers"
import { readPasted } from "../../../plugin/src/pasted"
import { type ChatgptPlan, request, useApi, useChange } from "../api"
import { Loaded, Page } from "../parts"
import { BeforeChatgpt, USAGE } from "./ai"
import { COPYING, type Device, thisDevice } from "./copying"
import { ChooseComputer, useWayBack } from "./plan-sign-in"

const ABOUT = "So that your agents can use your own ChatGPT plan."

export function NewChatgptSignIn() {
  return (
    <Page title="Sign in to ChatGPT" up={[useWayBack()]} about={ABOUT}>
      <BeforeChatgpt />
      <ChooseComputer path="/chatgpt-plans" page="/ai/chatgpt" firstName="ChatGPT" aboutName="To tell your accounts apart. Only you see it." />
    </Page>
  )
}

/** One account's sign-in. People can leave and come back at any point, also in another browser. */
export function ChatgptSignInPage() {
  const id = useParams().id ?? ""
  const plans = useApi<ChatgptPlan[]>("/chatgpt-plans", 2)
  const back = useWayBack()
  /** Only shown once. If they already had this account, the plan of this page is gone then. */
  const [finished, setFinished] = useState<{ name: string; result: Finished }>()
  /** As it was when they pasted the address, because it can be gone before the answer is here. */
  const [finishing, setFinishing] = useState<ChatgptPlan>()
  return (
    <Loaded query={plans}>
      {(plans) => {
        const plan = finishing ?? plans.find((one) => one.id === id)
        const now = finished ? plans.find((one) => one.id === finished.result.id) : plan
        const where = inList((now?.machines ?? []).map(({ name }) => name))
        const about = now && [now.name, where].filter(Boolean).join(", on ")
        return (
          <Page title="Sign in to ChatGPT" up={[back]} about={about || ABOUT}>
            {finished || plan?.signedIn ? (
              <Done text={finished ? afterSignIn(finished.name, finished.result, where) : `Your agents on ${where} can use ${plan?.name} now.`} />
            ) : plan ? (
              <SignIn key={id} plan={plan} finishing={(is) => setFinishing(is ? plan : undefined)} done={(result) => setFinished({ name: plan.name, result })} />
            ) : (
              <Over />
            )}
          </Page>
        )
      }}
    </Loaded>
  )
}

function Done({ text }: { text: string }) {
  const back = useWayBack()
  return (
    <Stack align="flex-start">
      <Alert color="green" role="status" title="Signed in" style={{ overflowWrap: "anywhere" }}>
        {text} What they do counts toward your ChatGPT plan.
      </Alert>
      <Group>
        <Button component={Link} to={back.to}>
          Back to {back.label}
        </Button>
        <Button variant="default" component="a" href={USAGE} target="_blank" rel="noreferrer">
          Manage usage
        </Button>
      </Group>
    </Stack>
  )
}

const Over = () => (
  <Stack align="flex-start">
    This sign-in is over, and nothing of it is left.
    <Button component={Link} to={`/ai/chatgpt${useWayBack().also}`}>
      Start again
    </Button>
  </Stack>
)

type Steps = { finishing: (is: boolean) => void; done: (result: Finished) => void }

function SignIn({ plan, ...steps }: { plan: ChatgptPlan } & Steps) {
  const navigate = useNavigate()
  const back = useWayBack()
  /** Nobody ever signed in to it, so nothing of it is needed if they change their mind. The browser
   * keeps this through a reload. On another device, they can remove it from the list. */
  const isNew = (useLocation().state as { isNew?: boolean } | null)?.isNew ?? false
  const { signingIn } = plan
  const [wasOpen, setWasOpen] = useState(signingIn)
  useEffect(() => {
    if (signingIn) setWasOpen(true)
  }, [signingIn])
  const start = useChange(() => request("POST", `/chatgpt-plans/${plan.id}/start`, { machineId: plan.machines[0]?.id }))
  const remove = useChange(() => request("DELETE", `/chatgpt-plans/${plan.id}`), { done: () => navigate(back.to) })
  const stop = isNew ? (
    <Button variant="default" loading={remove.isPending} onClick={() => remove.mutate()}>
      Cancel
    </Button>
  ) : (
    <Button variant="default" component={Link} to={back.to}>
      Cancel
    </Button>
  )

  if (plan.signingOut)
    return <Text>You are being signed out of this account on this computer. You can sign in again once that is done, which needs the computer to be online.</Text>
  if (plan.canSignIn) return <AtOpenAI id={plan.id} stop={stop} {...steps} />
  if (plan.preparing)
    return (
      <Stack align="flex-start">
        <Alert color="blue" role="status" icon={<Loader size="xs" />} title="Getting ready">
          Your agent on this computer starts, which can take a moment.
        </Alert>
        {stop}
      </Stack>
    )
  return (
    <Stack align="flex-start">
      <BeforeChatgpt />
      {wasOpen && (
        <Alert color="yellow" role="status">
          {(signingIn && plan.problem) || "This sign-in took too long. Start it again."}
        </Alert>
      )}
      <Group>
        <Button disabled={plan.machines.length === 0} loading={start.isPending} onClick={() => start.mutate()}>
          {wasOpen ? "Start again" : "Continue"}
        </Button>
        {stop}
      </Group>
    </Stack>
  )
}

/** Leads to OpenAI's page, and takes the address where that ends. The browser can't open that one,
 * because it is for a program on the same device. */
function AtOpenAI({ id, finishing, done, stop }: { id: string; stop: ReactNode } & Steps) {
  // Those from before still work for a while, such as in a tab that is open already.
  const { mutate: getLink, ...link } = useMutation<{ address: string }, Error>({
    mutationFn: () => request("POST", `/chatgpt-plans/${id}/link`, {}),
  })
  useEffect(() => getLink(), [getLink])
  const [text, setText] = useState("")
  const [mistake, setMistake] = useState("")
  const finish = useChange((address: string) => request<Finished>("POST", `/chatgpt-plans/${id}/finish`, { address }), {
    quiet: true,
    done,
  })
  const send = () => {
    const pasted = readPasted(text, location.host)
    setMistake(pasted.problem ?? "")
    if (pasted.problem !== undefined) return
    // It works only once, so nothing here keeps it.
    setText("")
    finishing(true)
    finish.mutate(pasted.address, {
      onError: ({ message }) => {
        finishing(false)
        setMistake(message)
        getLink()
      },
    })
  }

  let wrong = ""
  const checked = link.data && checkLink(link.data.address, { isNew: false }, (part) => (wrong = part))
  if (link.data && !checked)
    return (
      <Stack align="flex-start">
        <Alert color="red" role="alert" title="This link isn't safe">
          The swarm's server sent a link that doesn't lead only to OpenAI's page and back to your device. Don't sign in
          here. Tell the server's administrator that this was wrong in it: {wrong}.
        </Alert>
        {stop}
      </Stack>
    )
  return (
    <Stack component="form" align="flex-start" onSubmit={(event) => (event.preventDefault(), send())}>
      <Title order={2} size="h4">
        Before you go to OpenAI
      </Title>
      <List type="ordered" spacing="xs">
        <List.Item>Open OpenAI's page and sign in there.</List.Item>
        <List.Item>
          <b>The last page won't open. That's how it should be.</b> Your browser says that it can't reach 127.0.0.1.
        </List.Item>
        <List.Item>
          Copy the whole address of that page. It starts with http://127.0.0.1.
          <HowToCopy />
        </List.Item>
        <List.Item>Come back here and paste it below.</List.Item>
      </List>
      {link.error ? (
        <Alert color="yellow" role="alert">
          <Stack align="flex-start" gap="sm">
            {link.error.message}
            <Button size="xs" variant="default" onClick={() => getLink()}>
              Try again
            </Button>
          </Stack>
        </Alert>
      ) : (
        <Button component="a" href={checked?.address} target="_blank" rel="noreferrer" loading={!checked}>
          Continue with ChatGPT
        </Button>
      )}
      <TextInput
        label="Address of the page that didn't open"
        placeholder="http://127.0.0.1:…"
        value={text}
        onChange={(event) => setText(event.currentTarget.value)}
        onFocus={(event) => event.currentTarget.select()}
        error={mistake}
        errorProps={{ role: "alert" }}
        disabled={finish.isPending}
        w="100%"
        inputMode="url"
        // It has no name, so no browser saves it or puts it into an address.
        autoComplete="off"
        autoCapitalize="none"
        autoCorrect="off"
        spellCheck={false}
        data-1p-ignore
        data-lpignore="true"
      />
      <Group>
        <Button type="submit" variant="light" loading={finish.isPending}>
          Finish
        </Button>
        {stop}
      </Group>
      <Text size="sm" c="dimmed">
        You have 15 minutes. You can leave this page and come back.
      </Text>
    </Stack>
  )
}

/** For the device that they use now. They may open OpenAI's page on another one. */
function HowToCopy() {
  const [all, setAll] = useState(false)
  const here = thisDevice()
  const devices = all ? (Object.keys(COPYING) as Device[]) : [here]
  return (
    <>
      {devices.map((device) => (
        <Text key={device} size="sm" c="dimmed">
          {all && `${device}: `}
          {COPYING[device]}
        </Text>
      ))}
      {!all && (
        <Anchor component="button" type="button" size="sm" onClick={() => setAll(true)}>
          Another device
        </Anchor>
      )}
    </>
  )
}
