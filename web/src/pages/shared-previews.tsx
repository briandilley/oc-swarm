import { Alert, Button, Group, List as Points, Loader, Modal, Stack, Text } from "@mantine/core"
import { useState } from "react"
import { useParams } from "react-router"

import { Problem, request, useApi, useChange } from "../api"
import { Page, Section, ToCopy, When } from "../parts"
import { otherShown, type Previews, TabTrouble, useShownElsewhere, useTabs, Warning } from "./ports"

export type Shared = { id: string; sandboxId: string; port: number; endsAt: string }
type Invitation = { sandboxId: string; by: string; own: boolean; port: number; running: boolean; endsAt: string }

/** Lets the owner of a sandbox show one of its ports to others, and take that back. */
export function ShareButton({ sandbox, port, size = "compact-xs" }: { sandbox: string; port: number; size?: string }) {
  const { data } = useApi<Shared[]>("/shared-previews")
  const [asks, setAsks] = useState(false)
  const [link, setLink] = useState<string>()
  const shared = data?.find((one) => one.sandboxId === sandbox && one.port === port)
  const share = useChange(() => request<{ link: string }>("POST", `/sandboxes/${sandbox}/shared-previews`, { port }), {
    done: ({ link }) => setLink(link),
  })
  const close = () => {
    setAsks(false)
    setLink(undefined)
  }
  const stop = useChange((id: string) => request("DELETE", `/shared-previews/${id}`), { done: close })
  if (!data) return null
  return (
    <>
      <Button
        size={size}
        variant={shared ? "light" : "default"}
        style={{ flexShrink: 0 }}
        aria-label={shared ? `Port ${port} is shared` : `Share port ${port}`}
        onClick={() => setAsks(true)}
      >
        {shared ? "Shared" : "Share"}
      </Button>
      <Modal opened={asks} onClose={close} title={shared || link ? `Port ${port} is shared` : `Share port ${port}?`} closeOnClickOutside={!link}>
        <Stack>
          {link ? (
            <>
              <Text size="sm">Send this link to whoever should see your site. It can't be shown again.</Text>
              <ToCopy label="Link" value={link} />
              {shared && <Ends shared={shared} />}
            </>
          ) : shared ? (
            <>
              <Ends shared={shared} />
              <Text size="sm">The link can't be shown again. If you need a new one, stop sharing first. The old one doesn't work any more then.</Text>
            </>
          ) : (
            <>
              <Text fw={500}>Anyone with an account on this server who has the link can open your site. Nobody else can.</Text>
              <Points size="sm" spacing="xs">
                <Points.Item>They use your real running site. What they submit, change or delete there happens in your sandbox.</Points.Item>
                <Points.Item>They see whatever answers on this port, now or later. They don't get your conversation, files, terminal or other ports.</Points.Item>
                <Points.Item>It lasts until you stop sharing, but at most 7 days.</Points.Item>
                <Points.Item>It only works while your sandbox and the site run. Visitors don't keep the sandbox awake.</Points.Item>
              </Points>
            </>
          )}
          <Group justify="flex-end">
            {shared ? (
              <>
                <Button color="red" variant="light" loading={stop.isPending} onClick={() => stop.mutate(shared.id)}>
                  Stop sharing
                </Button>
                <Button onClick={close}>Done</Button>
              </>
            ) : link ? (
              <Button onClick={close}>Done</Button>
            ) : (
              <>
                <Button variant="default" onClick={close}>
                  Cancel
                </Button>
                <Button loading={share.isPending} onClick={() => share.mutate()}>
                  Share
                </Button>
              </>
            )}
          </Group>
        </Stack>
      </Modal>
    </>
  )
}

const Ends = ({ shared }: { shared: Shared }) => (
  <Text size="sm">
    It ends <When at={shared.endsAt} />, or as soon as you stop sharing. That also closes it for everyone who has it open.
  </Text>
)

/** Where a link from someone else leads. Nothing opens before the person asks for it. */
export function SharedPreviewPage() {
  const { link = "" } = useParams()
  const path = `/preview-links/${encodeURIComponent(link)}`
  const { data, error } = useApi<Invitation>(path)
  const previews = useApi<Previews>("/previews")
  const elsewhere = useShownElsewhere()
  const tabs = useTabs({ path, sandbox: data?.sandboxId ?? "" })
  const open = previews.data?.open.find((one) => one.sandboxId === data?.sandboxId && one.port === data.port)
  const close = useChange((id: string) => request("DELETE", `/previews/${id}`))
  const isGone = error instanceof Problem && error.status === 404
  if (error && (isGone || !data))
    return (
      <Page
        title={isGone ? "This link doesn't work" : "This preview can't be opened"}
        about={isGone ? "Whoever sent it may have stopped sharing, or it has ended. Ask them for a new one." : error.message}
      >
        {null}
      </Page>
    )
  if (!data || !previews.data) return <Loader aria-label="Loading" />
  return (
    <Page
      title={data.own ? "You share this preview" : `${data.by} shares a preview with you`}
      about={
        <>
          It ends <When at={data.endsAt} />, or earlier if {data.own ? "you stop" : `${data.by} stops`} sharing.
        </>
      }
    >
      <Section title={data.running ? `Open port ${data.port}?` : "Not now"}>
        {!previews.data.available ? (
          <Text>This server can't show previews.</Text>
        ) : !data.running ? (
          <Alert color="yellow" title="It isn't running right now">
            {data.own ? "Start your sandbox and the site first." : `Only ${data.by} can start it. This page notices when it runs.`}
          </Alert>
        ) : open ? (
          <>
            <Text>It is open in this browser.</Text>
            <Group>
              <Button loading={tabs.show.isPending} onClick={() => tabs.show.mutate(data.port)}>
                Show preview
              </Button>
              <Button variant="default" loading={close.isPending} onClick={() => close.mutate(open.id)}>
                Close preview
              </Button>
            </Group>
          </>
        ) : (
          <Warning
            {...(!data.own && { by: data.by })}
            named={previews.data.named !== undefined}
            others={otherShown(data.sandboxId, previews, elsewhere)}
            busy={tabs.show.isPending}
            open={() => tabs.show.mutate(data.port)}
          />
        )}
        <TabTrouble tabs={tabs} previews={previews.data} mt="md" />
      </Section>
    </Page>
  )
}
