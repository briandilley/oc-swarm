import {
  ActionIcon,
  Alert,
  Box,
  Button,
  Code,
  CopyButton,
  Group,
  Loader,
  Modal,
  ScrollArea,
  Stack,
  Switch,
  Tabs,
  Text,
  TextInput,
} from "@mantine/core"
import { useMediaQuery } from "@mantine/hooks"
import { notifications } from "@mantine/notifications"
import { IconChevronDown, IconChevronUp, IconPlus } from "@tabler/icons-react"
import { type ReactNode, useEffect, useRef, useState } from "react"
import { useParams, useSearchParams } from "react-router"

import { request, type Sandbox, useApi, useChange } from "../api"
import { confirm, Loaded, Page } from "../parts"
import type { TerminalScreen } from "../screen"
import { sleeps } from "./sandboxes"
import { asKeys, Connection, type State, withoutControls } from "../terminal"

type Terminal = { id: string; number: number; folder: string; idleSeconds: number; login: string | null }

/** Where a session's own terminals start, if it shares its sandbox with others. */
export const terminalsPath = (sandbox: string, folder?: string) =>
  `/sandboxes/${sandbox}/terminals${folder ? `?folder=${encodeURIComponent(folder)}` : ""}`

export function TerminalsPage() {
  const id = useParams().id ?? ""
  const sandbox = useApi<Sandbox>(`/sandboxes/${id}`)
  return <Loaded query={sandbox}>{(sandbox) => <Terminals key={sandbox.id} sandbox={sandbox} />}</Loaded>
}

function Terminals({ sandbox }: { sandbox: Sandbox }) {
  const path = `/sandboxes/${sandbox.id}/terminals`
  const [parameters, setParameters] = useSearchParams()
  const folder = parameters.get("folder") ?? ""
  const chosen = parameters.get("terminal")
  const choose = (id: string | null) =>
    setParameters(
      (all) => {
        if (id) all.set("terminal", id)
        else all.delete("terminal")
        return all
      },
      { replace: true },
    )
  const all = useApi<Terminal[]>(path)
  const start = useChange(
    () => request<{ id: string }>("POST", path, { folder, size: { columns: 80, rows: 24 } }),
    { done: ({ id }) => choose(id) },
  )
  // Opens the one that was used last, or a first one. Only once, so that closing all is possible.
  const opened = useRef(chosen !== null)
  // None is left in one that sleeps, and a new one wakes it up.
  const [asleep] = useState(sleeps(sandbox))
  useEffect(() => {
    if (opened.current || (!all.data && !asleep)) return
    opened.current = true
    if (!all.data) return start.mutate()
    const fitting = all.data.filter((one) => !one.login && (!folder || one.folder.endsWith(`/${folder}`)))
    const last = fitting.sort((a, b) => a.idleSeconds - b.idleSeconds)[0]
    if (last) choose(last.id)
    else start.mutate()
  }, [all.data])

  const end = useChange(
    ({ id, unlessBusy }: { id: string; unlessBusy: boolean }) =>
      request<{ ended: boolean }>("POST", `${path}/${id}/end`, { unlessBusy }).then(({ ended }) => ({ id, ended })),
    {
      done: ({ id, ended }) => {
        if (ended) return choose(all.data?.find((one) => one.id !== id)?.id ?? null)
        confirm({
          title: "End what runs in this terminal?",
          text: "A program is still running here. Closing the terminal ends it.",
          action: "Close terminal",
          run: () => end.mutate({ id, unlessBusy: false }),
        })
      },
    },
  )
  const add = (
    <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} loading={start.isPending} onClick={() => start.mutate()}>
      New terminal
    </Button>
  )
  return (
    <Page
      wide
      title="Terminals"
      up={[
        { to: "/", label: "Your machines" },
        { to: `/sandboxes/${sandbox.id}`, label: sandbox.name },
      ]}
      action={add}
      about="The server passes this terminal on, so whoever runs it could read along. So could programs in this sandbox, including agents. Nothing is recorded."
    >
      {start.isPending && sleeps(sandbox) && (
        <Group gap="xs" role="status">
          <Loader size="xs" />
          <Text size="sm">Your sandbox is waking up. That takes a moment.</Text>
        </Group>
      )}
      {all.error && !chosen && !start.isPending && <Alert color="yellow">{all.error.message}</Alert>}
      <Tabs value={chosen} onChange={choose}>
        <Tabs.List aria-label="Terminals">
          {all.data?.map(({ id, number, folder, login }) => (
            <Tabs.Tab key={id} value={id} title={folder}>
              {login ? `Sign-in to ${login}` : `Terminal ${number}`}
            </Tabs.Tab>
          ))}
        </Tabs.List>
        {chosen && (
          <Tabs.Panel value={chosen} pt="xs">
            <Shown
              key={chosen}
              path={`${path}/${chosen}`}
              close={
                all.data?.some(({ id }) => id === chosen) ? (
                  <Button
                    size="compact-sm"
                    variant="default"
                    loading={end.isPending}
                    onClick={() => end.mutate({ id: chosen, unlessBusy: true })}
                  >
                    Close
                  </Button>
                ) : null
              }
            />
          </Tabs.Panel>
        )}
      </Tabs>
      {!chosen && all.data?.length === 0 && !start.isPending && opened.current && <Text c="dimmed">No terminal is open.</Text>}
    </Page>
  )
}

/** Looks at the site itself, because the rest of an address can say anything. */
export function isAt(address: string, sites: readonly string[]) {
  if (!URL.canParse(address)) return false
  const { protocol, hostname } = new URL(address)
  return protocol === "https:" && sites.some((site) => hostname === site || hostname.endsWith(`.${site}`))
}

/** What a dialog asks or shows about the terminal. */
type Asking = { paste: string } | { link: string } | { text: string }

/** What differs between terminals for work and one for a single purpose. */
type ShownProps = {
  path: string
  close?: ReactNode
  /** Who wrote the links in it. */
  author?: string
  /** What people have to know about a link before they open it. */
  warning?: (address: string) => string | undefined
  /** Offers the first link in a button with this text. */
  link?: string
  /** What people write in the text box, which is always there then. */
  box?: string
  height?: string
  /** How people go on after its program ended, or after a problem, which has no exit code. */
  ended?: (exit?: number) => ReactNode
}

export function Shown({ path, close, author = "A program in the sandbox", warning, link, box: label, height, ended }: ShownProps) {
  const box = useRef<HTMLDivElement>(null)
  const [screen, setScreen] = useState<TerminalScreen>()
  const [connection, setConnection] = useState<Connection>()
  const [state, setState] = useState<State>("open")
  const [selected, setSelected] = useState(false)
  const [asking, setAsking] = useState<Asking>()
  const asked = useRef<Element>(null)
  const ask = (asking: Asking) => {
    asked.current = document.activeElement
    setAsking(asking)
  }
  // People go on where they were. As soon as the dialog is gone, or what they type next is lost.
  useEffect(() => {
    if (!asking && asked.current instanceof HTMLElement) asked.current.focus()
  }, [asking])
  const touch = useMediaQuery("(pointer: coarse)")
  const [boxOpened, setBoxOpened] = useState(false)
  const withBox = touch || boxOpened || label !== undefined
  const [firstLink, setFirstLink] = useState<string>()

  useEffect(() => {
    let leave = () => {}
    let left = false
    const start = async () => {
      // Large, and other pages don't need it.
      const { TerminalScreen } = await import("../screen")
      if (left) return
      const screen = new TerminalScreen(box.current!, {
        typed: (text) => connection.type(text),
        typedBytes: (text) => connection.typeBytes(text),
        asks: (paste) => ask({ paste }),
        link: (link) => ask({ link }),
        selected: setSelected,
        touched: (active) => connection.touch(active),
        written: () => link && setFirstLink(screen.firstLink()),
      })
      const lost = () =>
        notifications.show({ color: "yellow", title: "Check the terminal", message: "What you typed last may not have arrived." })
      const connection = new Connection(path, screen, setState, lost)
      leave = () => {
        connection.close()
        screen.close()
      }
      setScreen(screen)
      setConnection(connection)
      connection.show()
      if (!window.matchMedia("(pointer: coarse)").matches) screen.focus()
    }
    // Such as after an update of the server.
    start().catch(() => setState({ problem: "The terminal can't load. Reload this page." }))
    return () => {
      left = true
      leave()
    }
  }, [path])

  return (
    <Stack gap="xs">
      <Group justify="space-between" gap="xs">
        <Find screen={screen} />
        <Group gap="xs">
          <Button
            size="compact-sm"
            variant="default"
            disabled={!selected}
            onClick={() => screen && navigator.clipboard.writeText(screen.selection())}
          >
            Copy
          </Button>
          <Button size="compact-sm" variant="default" onClick={() => screen && ask({ text: screen.text() })}>
            Show as text
          </Button>
          {!touch && !label && (
            <Button
              size="compact-sm"
              variant="default"
              aria-expanded={boxOpened}
              onClick={() => {
                setBoxOpened(!boxOpened)
                if (boxOpened) screen?.focus()
              }}
            >
              Text box
            </Button>
          )}
          {close}
        </Group>
      </Group>
      <Happened state={state} takeBack={() => connection?.show()} ended={ended} />
      {link && firstLink && typeof state === "string" && (
        <div>
          <Button variant="default" onClick={() => ask({ link: firstLink })}>
            {link}
          </Button>
        </div>
      )}
      <Box
        ref={box}
        role="region"
        aria-label="Terminal"
        h={height ?? (touch ? "max(240px, calc(100dvh - 472px))" : `max(280px, calc(100dvh - ${boxOpened ? 422 : 332}px))`)}
        p={6}
        bg="#1a1b1e"
        // xterm.js fills all of the height with lines, which must not include the padding.
        style={{ borderRadius: "var(--mantine-radius-md)", overflow: "hidden", boxSizing: "content-box" }}
      />
      {touch && screen && connection && <Keys screen={screen} type={(text) => connection.type(text)} />}
      {withBox && screen && connection && (
        <TextBox label={label ?? "Text to type"} screen={screen} type={(text) => connection.type(text)} autoFocus={!touch} />
      )}
      <Asked author={author} warning={warning} asking={asking} type={(text) => connection?.type(text)} done={() => setAsking(undefined)} />
    </Stack>
  )
}

function Happened({ state, takeBack, ended }: { state: State; takeBack: () => void; ended: ShownProps["ended"] }) {
  if (state === "open") return null
  if (state === "moved")
    return (
      <Alert color="yellow" role="status">
        <Group justify="space-between">
          Another page shows this terminal now.
          <Button size="xs" variant="default" onClick={takeBack}>
            Use it here
          </Button>
        </Group>
      </Alert>
    )
  if ("waiting" in state)
    return (
      <Alert color="yellow" role="status" icon={<Loader size="xs" />}>
        {state.waiting || "Connecting to the terminal. Programs in it keep running."}
      </Alert>
    )
  if ("exit" in state && ended) return ended(state.exit)
  return (
    <>
      <Alert color={"problem" in state ? "red" : "gray"} role="status">
        {"problem" in state ? state.problem : "This terminal has ended."}
      </Alert>
      {ended?.()}
    </>
  )
}

function Find({ screen }: { screen: TerminalScreen | undefined }) {
  const [text, setText] = useState("")
  const [missing, setMissing] = useState(false)
  const find = (back: boolean) => setMissing(text !== "" && !screen?.find(text, back))
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        find(true)
      }}
    >
      <Group gap={4} wrap="nowrap">
        <TextInput
          size="xs"
          aria-label="Search"
          placeholder="Search"
          value={text}
          error={missing}
          onChange={(event) => {
            setText(event.currentTarget.value)
            setMissing(false)
          }}
          {...PLAIN}
        />
        <ActionIcon type="submit" variant="default" aria-label="Find earlier">
          <IconChevronUp size={14} />
        </ActionIcon>
        <ActionIcon variant="default" aria-label="Find later" onClick={() => find(false)}>
          <IconChevronDown size={14} />
        </ActionIcon>
      </Group>
    </form>
  )
}

/** Phones would change commands and remember passwords otherwise. */
const PLAIN = { spellCheck: false, autoCorrect: "off", autoCapitalize: "none", autoComplete: "off" } as const

type Types = { screen: TerminalScreen; type: (text: string) => void }

/** What a phone's keyboard lacks. */
function Keys({ screen, type }: Types) {
  const key = (label: string, press: () => void, name = label) => (
    <Button size="compact-md" variant="default" aria-label={name} onClick={press}>
      {label}
    </Button>
  )
  return (
    <Group gap={6}>
      {key("Esc", () => type("\x1b"))}
      {key("Tab", () => type("\t"))}
      {key("Ctrl+C", () => type("\x03"))}
      {key("Enter", () => type("\r"))}
      {key("←", () => screen.arrow("D"), "Left")}
      {key("↑", () => screen.arrow("A"), "Up")}
      {key("↓", () => screen.arrow("B"), "Down")}
      {key("→", () => screen.arrow("C"), "Right")}
    </Group>
  )
}

/** A line to write or paste before it is sent. */
function TextBox({ label, screen, type, autoFocus }: Types & { label: string; autoFocus: boolean }) {
  const [text, setText] = useState("")
  const [hidden, setHidden] = useState(false)
  return (
    <Stack gap="xs">
      <form
        onSubmit={(event) => {
          event.preventDefault()
          type(`${withoutControls(text)}\r`)
          setText("")
        }}
      >
        <Group gap="xs" wrap="nowrap">
          <TextInput
            // iPhones zoom in on anything smaller.
            size="md"
            aria-label={label}
            placeholder={label}
            autoFocus={autoFocus}
            value={text}
            onChange={(event) => setText(event.currentTarget.value)}
            onPaste={(event) => {
              const pasted = event.clipboardData.getData("text/plain")
              // This field would join the lines.
              if (!/[\r\n]/.test(pasted.trimEnd())) return
              event.preventDefault()
              screen.paste(pasted)
            }}
            // Not a password field, because browsers offer to save what is in those.
            styles={{ root: { flex: 1 }, input: hidden ? { WebkitTextSecurity: "disc" } as object : {} }}
            {...PLAIN}
          />
          <Button type="submit" size="md">Send</Button>
        </Group>
      </form>
      <Switch label="Hide what I type" checked={hidden} onChange={(event) => setHidden(event.currentTarget.checked)} />
    </Stack>
  )
}

type AskedProps = Pick<ShownProps, "warning"> & {
  author: string
  asking: Asking | undefined
  type: (text: string) => void
  done: () => void
}

function Asked({ asking, type, done, author, warning }: AskedProps) {
  if (!asking) return null
  if ("paste" in asking)
    return (
      <Modal opened onClose={done} title="Paste several lines?" size="lg">
        <Stack>
          <Text size="sm">The program in this terminal takes each line as if you typed it, and may run it at once.</Text>
          <Content text={asking.paste} />
          <Group justify="flex-end">
            {/* Many people press Enter right after they paste. */}
            <Button variant="default" data-autofocus onClick={done}>
              Cancel
            </Button>
            <Button
              onClick={() => {
                type(asKeys(asking.paste))
                done()
              }}
            >
              Paste
            </Button>
          </Group>
        </Stack>
      </Modal>
    )
  if ("link" in asking) {
    // Shows letters of other alphabets in the name of a site as what they are.
    const address = URL.canParse(asking.link) ? new URL(asking.link).href : asking.link
    const careful = warning?.(address)
    return (
      <Modal opened onClose={done} title="Open this link?" size="lg">
        <Stack>
          <Text size="sm">{author} wrote this address.</Text>
          {careful && (
            <Alert color="red" role="alert">
              {careful}
            </Alert>
          )}
          <Content text={address} />
          <Group justify="flex-end">
            <Copy text={address} />
            <Button component="a" variant={careful ? "default" : "filled"} href={address} target="_blank" rel="noopener noreferrer" onClick={done}>
              Open
            </Button>
          </Group>
        </Stack>
      </Modal>
    )
  }
  return (
    <Modal opened onClose={done} title="Terminal as text" size="xl">
      <Stack>
        <Content text={asking.text} />
        <Group justify="flex-end">
          <Copy text={asking.text} />
        </Group>
      </Stack>
    </Modal>
  )
}

const Content = ({ text }: { text: string }) => (
  <ScrollArea.Autosize mah="50dvh" viewportProps={{ tabIndex: 0, "aria-label": "Content" }}>
    <Code block style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
      {text}
    </Code>
  </ScrollArea.Autosize>
)

const Copy = ({ text }: { text: string }) => (
  <CopyButton value={text}>
    {({ copied, copy }) => (
      <Button variant="default" onClick={copy}>
        {copied ? "Copied" : "Copy"}
      </Button>
    )}
  </CopyButton>
)
