import { ActionIcon, Alert, Box, Button, Group, Loader, Modal, Paper, SegmentedControl, Select, Stack, Text } from "@mantine/core"
import { useMediaQuery } from "@mantine/hooks"
import { notifications } from "@mantine/notifications"
import { IconLayoutSidebarLeftCollapse, IconLayoutSidebarLeftExpand, IconReload, IconX } from "@tabler/icons-react"
import { type ReactNode, useEffect, useRef, useState } from "react"
import { flushSync } from "react-dom"
import { useSearchParams } from "react-router"

import { type OpenSession, Problem, request, useApi, useChange } from "../api"
import { browserKeepsKeyboard, guardKeyboard } from "../keyboard"
import { type Listening, type Opened, otherShown, PATIENCE, type Previews, TabTrouble, tellShown, useShownElsewhere, useTabs, Warning } from "./ports"
import { ShareButton, useSharing } from "./shared-previews"

type Side = "chat" | "preview"
/** A port that the person chose, and whether for a tab. */
type Choice = { port: number; tab: boolean }
/** What the person sees in a window with room for both. */
type View = "both" | Side

/** Wide enough for a conversation and a site next to each other. */
const WIDE = "(min-width: 75em)"
/** How long the browser's own error page may stand there before we look what the server knows, in milliseconds. */
const SETTLES = 1_500
const START =
  "Start this project's development server in the background and keep it running, so that I can see the site in the preview. Then tell me its port."

/** What a page in there may do. It can't lead this one elsewhere, nor stop it with a dialog. */
const MAY = "allow-scripts allow-same-origin allow-forms allow-downloads allow-popups allow-popups-to-escape-sandbox"

/** Whether the person has read the warning about previews of a sandbox in this browser. */
const accepted = {
  key: (sandbox: string) => `preview-accepted-${sandbox}`,
  has: (sandbox: string) => {
    try {
      return localStorage.getItem(accepted.key(sandbox)) !== null
    } catch {
      return false
    }
  },
  add: (sandbox: string) => {
    try {
      localStorage.setItem(accepted.key(sandbox), "yes")
    } catch {
      // It asks again next time.
    }
  },
  remove: (sandbox: string) => {
    try {
      localStorage.removeItem(accepted.key(sandbox))
    } catch {
      // Then nothing is in there.
    }
  },
}

export type Preview = ReturnType<typeof usePreview>

/** The preview next to a session. Nothing opens before the person asks for it. */
export function usePreview(session: OpenSession) {
  const works = !session.endedBecause && !["cloning", "notCloned"].includes(session.state)
  const sandbox = (works && session.sandboxId) || undefined
  const [frame, setFrame] = useState<Opened & { sandbox: string; port: number; at: number; hadTab: boolean }>()
  // As long as there is a frame, it has to go once the preview is closed, whether anyone looks or not.
  const previews = useApi<Previews>(sandbox || frame ? "/previews" : undefined, 5, { hidden: frame !== undefined })
  const available = Boolean(sandbox && previews.data?.available)
  const ports = useApi<Listening>(available ? `/sandboxes/${sandbox}/ports` : undefined)
  // Where a page in a frame may take the keyboard at any time, it is never next to anything that takes text or a decision.
  const wide = useMediaQuery(WIDE, undefined, { getInitialValueInEffect: false }) && browserKeepsKeyboard()
  /** Nothing until the person opens it. */
  const [view, setViewWide] = useState<View>()
  /** What they see if there is only room for one. */
  const [side, setSide] = useState<Side>("preview")
  const setView = (view: View) => {
    setViewWide(view)
    setSide(view === "chat" ? "chat" : "preview")
  }
  const [asks, setAsks] = useState<Choice>()
  const elsewhere = useShownElsewhere()
  const tabs = useTabs({ path: `/sandboxes/${sandbox}/previews`, sandbox: sandbox ?? "" }, () => setAsks(undefined))

  const open = previews.data?.open ?? []
  const listed = (!ports.error && ports.data?.ports) || []
  const others = otherShown(sandbox, previews, elsewhere)
  // It may be closed already.
  const end = useChange((id: string) =>
    request("DELETE", `/previews/${id}/inside`).catch((error) => {
      if (!(error instanceof Problem && error.status === 404)) throw error
    }),
  )
  const closed = useRef(0)
  const ask = async (port: number) => {
    const before = closed.current
    const opened = await request<Opened>("POST", `/sandboxes/${sandbox}/previews`, { port, embedded: true })
    return { ...opened, isUnwanted: closed.current !== before }
  }
  const show = useChange(ask, {
    done: ({ isUnwanted, ...opened }, port) => {
      // The person closed it meanwhile.
      if (isUnwanted) return end.mutate(opened.id)
      const hadTab = open.some(({ id, arrived }) => id === opened.id && arrived)
      if (!sandbox) return
      tellShown(sandbox)
      setFrame({ ...opened, sandbox, port, at: Date.now(), hadTab })
      accepted.add(sandbox)
      setAsks(undefined)
      if (!view) setView("both")
    },
  })
  /** Whether a link led the person here, and they haven't agreed to anything since. */
  const isLedHere = useRef(false)
  const go = ({ port, tab }: Choice) => {
    isLedHere.current = false
    ;(tab ? tabs.show : show).mutate(port)
  }
  const choose = (port: number, tab = false) => {
    // Opening this one closes those, so it says that each time.
    if (sandbox && accepted.has(sandbox) && !others && !isLedHere.current) go({ port, tab })
    else setAsks({ port, tab })
  }
  const leave = () => {
    closed.current += 1
    if (frame) end.mutate(frame.id)
    setFrame(undefined)
  }
  // `/swarm-preview` in OpenCode leads here. Anyone can make such a link, so it always asks.
  const [query, setQuery] = useSearchParams()
  const isLed = query.has("preview")
  const isReady = previews.data !== undefined && (!available || ports.data !== undefined || ports.isError)
  useEffect(() => {
    if (!isLed || !isReady) return
    // Not again when the page reloads.
    setQuery(
      (query) => {
        query.delete("preview")
        return query
      },
      { replace: true },
    )
    const [first] = listed
    if (!available || view) return
    isLedHere.current = true
    if (first) setAsks({ port: first.number, tab: false })
    else setView("both")
  }, [isLed, isReady])
  const isReplaced = frame && elsewhere && elsewhere.sandbox !== frame.sandbox && elsewhere.at >= frame.at
  const known = open.find(({ id }) => id === frame?.id)
  const isKnown = frame !== undefined && previews.dataUpdatedAt > frame.at
  return {
    available,
    sandbox,
    named: previews.data?.named,
    ports,
    listed,
    others,
    asks,
    setAsks,
    tabs,
    isOpening: show.isPending || tabs.show.isPending,
    show,
    go,
    choose,
    frame,
    /** What the server knows about it. */
    known,
    /** Then the page in there has to go. */
    isClosed: frame !== undefined && (!available || Boolean(isReplaced) || (isKnown && !known)),
    open,
    view,
    setView,
    /** In a narrow window. A wide one later shows both again, unless they had hidden the chat. */
    turnTo: (side: Side) => {
      setSide(side)
      if (side === "preview" && view === "chat") setViewWide("both")
    },
    wide,
    showsChat: !view || (wide ? view !== "preview" : side === "chat"),
    showsPreview: view !== undefined && (wide ? view !== "chat" : side === "preview"),
    start: () => {
      const [first] = listed
      if (view || !first) setView("both")
      else choose(first.number)
    },
    close: () => {
      leave()
      setViewWide(undefined)
    },
    /** The page in there took the keyboard, so it asks again before the next one. */
    takeAway: () => {
      if (frame) accepted.remove(frame.sandbox)
      leave()
    },
  }
}

export function PreviewButton({ preview }: { preview: Preview }) {
  if (!preview.available || (preview.view && !preview.wide)) return null
  if (preview.showsPreview)
    return (
      <Button size="xs" variant="default" onClick={() => preview.setView("chat")}>
        Hide preview
      </Button>
    )
  return (
    <Button size="xs" variant={preview.listed.length > 0 ? "light" : "default"} loading={preview.show.isPending} onClick={preview.start}>
      Show preview
    </Button>
  )
}

/** The conversation, with the preview on its right once that is open. */
export function BesidePreview(props: { preview: Preview; session: OpenSession; isWaiting: boolean; children: ReactNode }) {
  const { preview, session, isWaiting, children } = props
  const { view, turnTo, wide, showsChat, showsPreview, asks, setAsks } = preview
  // Hidden instead of taken away, because a page in there would start again.
  const visible = (shown: boolean) => (shown ? {} : { display: "none" })
  return (
    <>
      {view && !wide && (
        <SegmentedControl
          fullWidth
          mb="md"
          aria-label="What to show"
          data={[
            { value: "chat", label: "Chat" },
            { value: "preview", label: "Preview" },
          ]}
          value={showsChat ? "chat" : "preview"}
          onChange={(value) => turnTo(value as Side)}
          style={{ position: "sticky", top: "calc(var(--app-shell-header-height) + var(--mantine-spacing-xs))", zIndex: 2 }}
        />
      )}
      <Box style={{ display: "flex", alignItems: "flex-start", gap: "var(--mantine-spacing-lg)" }}>
        <Box style={{ flex: wide && showsPreview ? "0 0 26rem" : "1 1 0", minWidth: 0, ...visible(showsChat) }}>{children}</Box>
        {view && (
          <Paper
            withBorder
            component="section"
            aria-label="Preview"
            style={{
              flex: "1 1 0",
              minWidth: 0,
              display: "flex",
              flexDirection: "column",
              overflow: "hidden",
              position: "sticky",
              top: "calc(var(--app-shell-header-height) + var(--mantine-spacing-xl))",
              height: `calc(100dvh - var(--app-shell-header-height) - ${wide ? "2 * var(--mantine-spacing-xl)" : "7.5rem"})`,
              ...visible(showsPreview),
            }}
          >
            {isWaiting && !showsChat && (
              // Only says so. What takes an answer stays in the conversation.
              <Alert color="yellow" role="status" p="xs" radius={0} style={{ flexShrink: 0 }}>
                The agent is waiting for you in the chat.
              </Alert>
            )}
            <Panel preview={preview} session={session} />
          </Paper>
        )}
      </Box>
      <Modal opened={asks !== undefined} onClose={() => setAsks(undefined)} title={`Open a preview of port ${asks?.port ?? ""}?`}>
        {asks !== undefined && (
          <Warning
            embedded={!asks.tab}
            named={preview.named !== undefined}
            others={preview.others}
            busy={preview.isOpening}
            open={() => preview.go(asks)}
            cancel={() => setAsks(undefined)}
          />
        )}
      </Modal>
    </>
  )
}

function Panel({ preview, session }: { preview: Preview; session: OpenSession }) {
  const { available, isClosed, listed, ports, show, choose, tabs, wide, view, setView } = preview
  const frame = isClosed ? undefined : preview.frame
  const sharing = useSharing(preview.sandbox)
  const isListed = listed.some(({ number }) => number === frame?.port)
  const all = [
    ...listed.map(({ number, command }) => ({ value: `${number}`, label: command ? `${number} · ${command}` : `${number}` })),
    ...(frame && !isListed ? [{ value: `${frame.port}`, label: `${frame.port}` }] : []),
  ]
  return (
    <>
      <Group p="xs" gap="xs" wrap="nowrap" style={{ borderBottom: "1px solid var(--mantine-color-default-border)" }}>
        {wide && (
          <Icon name={view === "preview" ? "Show chat" : "Hide chat"} onClick={() => setView(view === "preview" ? "both" : "preview")}>
            {view === "preview" ? <IconLayoutSidebarLeftExpand size={18} /> : <IconLayoutSidebarLeftCollapse size={18} />}
          </Icon>
        )}
        {frame ? (
          <Select
            aria-label="Port"
            size="xs"
            style={{ flex: 1, minWidth: 0 }}
            data={all}
            value={`${frame.port}`}
            onChange={(port) => port && port !== `${frame.port}` && choose(Number(port))}
            allowDeselect={false}
          />
        ) : (
          <Text size="sm" fw={500} style={{ flex: 1 }}>
            Preview
          </Text>
        )}
        {frame && (
          <>
            <Icon name="Reload preview" busy={show.isPending} onClick={() => choose(frame.port)}>
              <IconReload size={18} />
            </Icon>
            <Button
              size="compact-sm"
              variant="default"
              style={{ flexShrink: 0 }}
              title="Signing in to your site may only work in a tab"
              loading={tabs.show.isPending}
              onClick={() => choose(frame.port, true)}
            >
              Open in tab
            </Button>
            <ShareButton size="compact-sm" sharing={sharing} port={frame.port} />
          </>
        )}
        <Icon name="Close preview" onClick={preview.close}>
          <IconX size={18} />
        </Icon>
      </Group>
      {sharing.dialog}
      <TabTrouble tabs={tabs} previews={preview} m="xs" />
      {frame ? (
        <>
          <Late key={frame.url} preview={preview} frame={frame} isCovered={preview.asks !== undefined || sharing.isOpen} />
          {ports.data && !ports.error && !ports.data.more && !isListed && (
            <Alert color="yellow" m="xs" title={`Nothing answers on port ${frame.port} now`}>
              <Stack gap="xs" align="flex-start">
                <Text size="sm">The preview keeps trying.</Text>
                <Ask session={session} />
              </Stack>
            </Alert>
          )}
        </>
      ) : (
        <Stack p="lg" gap="sm" align="flex-start" style={{ overflowY: "auto" }}>
          {isClosed && (
            <>
              <Text>This preview was closed.</Text>
              <Text size="sm" c="dimmed">
                That happens when you close it on the sandbox's page or show another sandbox, when the sandbox stops, the session ends or the server restarts,
                or after a day without use.
              </Text>
            </>
          )}
          {!available ? null : listed.length > 0 ? (
            listed.map(({ number, command }) => (
              <Group key={number} gap="xs">
                <Button size="xs" onClick={() => choose(number)}>
                  Show port {number}
                </Button>
                <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
                  {command}
                </Text>
              </Group>
            ))
          ) : ports.isPending ? (
            <Loader size="xs" aria-label="Looking for ports" />
          ) : (
            <>
              <Text>{ports.error ? ports.error.message : "Nothing is running yet."}</Text>
              {!ports.error && (
                <Text size="sm" c="dimmed">
                  Once a program in the sandbox waits for connections, such as a development server, you can show it here.
                </Text>
              )}
              {!ports.error && <Ask session={session} />}
            </>
          )}
        </Stack>
      )}
    </>
  )
}

const Icon = (props: { name: string; busy?: boolean; onClick: () => void; children: ReactNode }) => (
  <ActionIcon variant="subtle" color="gray" aria-label={props.name} title={props.name} loading={props.busy ?? false} onClick={props.onClick}>
    {props.children}
  </ActionIcon>
)

/** The page itself. Says so if it never arrives, because nobody can see why from outside of it. */
function Late({ preview, frame, isCovered }: { preview: Preview; frame: NonNullable<Preview["frame"]>; isCovered: boolean }) {
  const { known, named, show } = preview
  const [late, setLate] = useState(false)
  const [loaded, setLoaded] = useState(false)
  useEffect(() => {
    const timer = setTimeout(
      async () => {
        const now = await request<Previews>("GET", "/previews").catch(() => undefined)
        setLate(now?.open.some(({ id, embedded }) => id === frame.id && !embedded) ?? false)
      },
      loaded ? SETTLES : PATIENCE,
    )
    return () => clearTimeout(timer)
  }, [frame.id, loaded])
  const page = useRef<HTMLIFrameElement>(null)
  useEffect(() => {
    if (!page.current) return
    return guardKeyboard(page.current, (field) => {
      // At once, or the next key would arrive there too.
      flushSync(preview.takeAway)
      field.focus({ preventScroll: true })
      notifications.show({
        id: "keyboard",
        color: "yellow",
        title: "The preview was closed",
        message: "Its page took over your keyboard while you were typing here. The last character may have gone there. Go on typing, and only open it again if you trust its code.",
        autoClose: false,
      })
    })
  }, [])
  const fails = late && known?.embedded === false
  // Only once, after the person got through to it in a tab.
  const again = fails && known.arrived && !frame.hadTab
  useEffect(() => {
    if (again) show.mutate(frame.port)
  }, [again])
  return (
    <>
      {fails && (
        <Alert color="yellow" m="xs" title="Your browser doesn't show the preview here">
          <Stack gap="xs" align="flex-start">
            <Text size="sm">
              Choose “Open in tab”.{" "}
              {location.protocol === "https:" && !named && "Your browser may first ask you about its certificate there, which it can't do here. "}
              Some browsers only show previews in a tab.
            </Text>
            <Button size="xs" variant="default" loading={show.isPending} onClick={() => show.mutate(frame.port)}>
              Try again
            </Button>
          </Stack>
        </Alert>
      )}
      <iframe
        ref={page}
        title={`Preview of port ${frame.port}`}
        src={frame.url}
        sandbox={MAY}
        allow="focus-without-user-activation 'none'"
        onLoad={() => setLoaded(true)}
        // Never behind a dialog of ours, which it could take the keyboard from.
        style={{ flex: 1, width: "100%", minHeight: 0, border: 0, ...(isCovered && { display: "none" }) }}
      />
    </>
  )
}

/** Sends the agent a prompt, but only once the person presses the button. */
function Ask({ session }: { session: OpenSession }) {
  const ask = useChange(() => request("POST", `/sessions/${session.id}/prompts`, { text: START, files: [] }))
  if (!session.aiConnectionId || session.modelGone) return null
  if (ask.isSuccess) return <Text size="sm">The agent has your prompt. You can show the site here once it runs.</Text>
  return (
    <>
      <Button size="xs" variant="light" loading={ask.isPending} onClick={() => ask.mutate()}>
        Ask the agent to start the site
      </Button>
      <Text size="xs" c="dimmed">
        This sends: “{START}”
      </Text>
    </>
  )
}
