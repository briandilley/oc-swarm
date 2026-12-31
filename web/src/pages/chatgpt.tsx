import { Alert, Anchor, Button, Group, List, Loader, Stack, Text, TextInput, Title } from "@mantine/core"
import { useMutation } from "@tanstack/react-query"
import { type ReactNode, useEffect, useState } from "react"

import { afterSignIn, checkLink, type Finished } from "../../../plugin/src/chatgpt"
import { leaving } from "../../../plugin/src/computers"
import { readPasted } from "../../../plugin/src/pasted"
import { type ChatgptPlan, request, useChange } from "../api"
import { Page } from "../parts"
import { BeforeChatgpt, USAGE } from "./ai"
import { COPYING, type Device, thisDevice } from "./copying"
import { type Answer, CHATGPT, ChooseComputers, Done, forget, Instead, IsItTheSame, on, Over, SameAsThere, SignInPage, type Step, useGoOn, useKept, useWayBack, useWhose } from "./plan-sign-in"

export function NewChatgptSignIn() {
  const service = useWhose(CHATGPT)
  return (
    <Page title={service.title} up={[useWayBack()]} about={service.about}>
      <BeforeChatgpt />
      <ChooseComputers service={service} />
    </Page>
  )
}

/** One account's sign-in, on one computer after the other. */
export function ChatgptSignInPage() {
  return <SignInPage<ChatgptPlan> service={useWhose(CHATGPT)}>{(step) => <OnComputer key={`${step.id} ${step.machine}`} step={step} />}</SignInPage>
}

function OnComputer({ step }: { step: Step<ChatgptPlan> }) {
  const { service, plan, where } = step
  /** Only shown once. If they already had this account, the plan of this page is gone then. */
  const [finished, setFinished] = useState<{ name: string; result: Finished }>()
  /** As it was when they pasted the address, because it can be gone before the answer is here. */
  const [finishing, setFinishing] = useState<ChatgptPlan>()
  const [answer, setAnswer] = useState<Answer>()
  const login = finishing ?? step.login
  // It stays open until they answer, also after a reload or on another device. While the page still
  // waits, the agents may be comparing.
  if (!answer && !finishing && step.login && !step.login.signingOut && (finished?.result.unsure || step.login.unsure)) {
    const as = finished?.result.hint ? ` as ${finished.result.hint}` : ""
    const question = `You signed in${as}. Is that the account that you use as ${step.login.name}?`
    return <IsItTheSame {...{ step, question }} answered={setAnswer} signedOut={() => setFinished(undefined)} />
  }
  // The login isn't in this plan any more then, also if they only answered later.
  const own = typeof answer === "object" ? answer.name : undefined
  if (own || finished || (login?.signedIn && !login.signingOut)) {
    const text =
      finished && !own ? afterSignIn(finished.name, finished.result, where) : `${service.agents} on ${where} can use ${own ?? login?.name} now.`
    return (
      <Done step={own ? { ...step, offer: undefined, summary: "" } : step} text={`${text} What they do counts toward your ChatGPT plan.`}>
        <Button variant="default" component="a" href={USAGE} target="_blank" rel="noreferrer">
          Manage usage
        </Button>
      </Done>
    )
  }
  if (!plan && !finishing) return <Over service={service} />
  return (
    <SignIn
      step={step}
      login={login}
      finishing={(is) => setFinishing(is ? step.login : undefined)}
      done={(result) => {
        setFinishing(undefined)
        setFinished({ name: plan?.name ?? login?.name ?? "", result })
      }}
    />
  )
}

type Steps = { finishing: (is: boolean) => void; done: (result: Finished) => void }

function SignIn({ step, login: now, ...steps }: { step: Step<ChatgptPlan>; login: ChatgptPlan | undefined } & Steps) {
  const { service, id, machine } = step
  const { isNew, problem } = useKept()
  const start = useGoOn(step)
  // The list can show it before the request that starts it has ended. Only then the page knows whether it's new.
  const login = start.isPending ? undefined : now
  const signingIn = login?.signingIn ?? false
  const [wasOpen, setWasOpen] = useState(signingIn)
  useEffect(() => {
    if (signingIn) setWasOpen(true)
  }, [signingIn])
  const cancel = async () => {
    if (isNew && login) await forget(service, id, machine)
  }
  const stop = <Instead step={step} cancel={cancel} wait={start.isPending} />
  const same = (
    <SameAsThere
      step={step}
      check={({ where, offline }) =>
        offline ? `${where} is offline, so we can't check that it's the same account.` : `Use the same account as on ${where}. We check it.`
      }
    />
  )

  if (login?.signingOut)
    return <Text>{leaving(login.login)} You can sign in again once that is done.</Text>
  if (login?.canSignIn) return <AtOpenAI at={{ path: `${service.path}/${id}`, machine }} same={same} stop={stop} {...steps} />
  if (login?.preparing)
    return (
      <Stack align="flex-start">
        <Alert color="blue" role="status" icon={<Loader size="xs" />} title="Getting ready">
          Your agent on this computer starts, which can take a moment.
        </Alert>
        {same}
        <Group>{stop}</Group>
      </Stack>
    )
  const why = signingIn ? login?.problem : problem
  return (
    <Stack align="flex-start">
      <BeforeChatgpt />
      {same}
      {(wasOpen || why) && !start.isPending && (
        <Alert color="yellow" role="status">
          {why || "This sign-in took too long. Start it again."}
        </Alert>
      )}
      <Group>
        <Button disabled={!machine} loading={start.isPending} onClick={() => machine && start.mutate({ machine, login })}>
          {why ? "Try again" : wasOpen ? "Start again" : "Continue"}
        </Button>
        {stop}
      </Group>
    </Stack>
  )
}

/** Leads to OpenAI's page, and takes the address where that ends. The browser can't open that one,
 * because it is for a program on the same device. */
function AtOpenAI({ at, finishing, done, same, stop }: { at: { path: string; machine: string | undefined }; same: ReactNode; stop: ReactNode } & Steps) {
  const { path } = at
  // Those from before still work for a while, such as in a tab that is open already.
  const { mutate: getLink, ...link } = useMutation<{ address: string }, Error>({
    mutationFn: () => request("POST", `${path}/link${on(at.machine)}`, {}),
  })
  useEffect(() => getLink(), [getLink])
  const [text, setText] = useState("")
  const [mistake, setMistake] = useState("")
  const finish = useChange((address: string) => request<Finished>("POST", `${path}/finish${on(at.machine)}`, { address }), {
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
      {same}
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
