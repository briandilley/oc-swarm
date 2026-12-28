import { Alert, Button, Group, List, Loader, Modal, Progress as Bar, ScrollArea, Stack, Text } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import { useMutation } from "@tanstack/react-query"

import { request, useApi } from "../api"
import { type Prepared, type Progress, useDownload } from "../files"
import { NotDownloaded, size } from "../parts"

/** Says what will be in the zip file before someone downloads it, and what became of it. */
export function DownloadFolder({ sandbox, path }: { sandbox: string; path: string }) {
  const [opened, { open, close }] = useDisclosure()
  const prepare = useMutation<Prepared, Error, boolean>({
    mutationFn: (hidden) => request("POST", `/sandboxes/${sandbox}/downloads`, { path, hidden }),
  })
  const again = () => prepare.mutate(prepare.variables ?? false)
  return (
    <>
      <Button
        variant="default"
        onClick={() => {
          open()
          prepare.mutate(false)
        }}
      >
        Download folder
      </Button>
      <Modal opened={opened} onClose={close} title="Download this folder" closeButtonProps={{ "aria-label": "Close" }}>
        {prepare.isPending ? (
          <Group gap="xs">
            <Loader size="xs" />
            <Text size="sm">Counting the files</Text>
          </Group>
        ) : prepare.error ? (
          <Stack align="flex-start">
            <Alert color="yellow" role="alert" w="100%">
              {prepare.error.message}
            </Alert>
            <Button size="xs" variant="default" onClick={again}>
              Try again
            </Button>
          </Stack>
        ) : (
          prepare.data && (
            <Ready
              key={prepare.data.id}
              address={`/sandboxes/${sandbox}/downloads/${prepare.data.id}`}
              ready={prepare.data}
              withHidden={prepare.variables}
              change={prepare.mutate}
              again={again}
            />
          )
        )}
      </Modal>
    </>
  )
}

function Ready(props: {
  address: string
  ready: Prepared
  withHidden: boolean
  change: (withHidden: boolean) => void
  again: () => void
}) {
  const { address, ready, withHidden, change, again } = props
  const progress = useApi<Progress>(`${address}/progress`, 1)
  const download = useDownload(address)
  const count = ready.files.toLocaleString()
  const hidden =
    ready.moreHidden || ready.hidden === 0 ? "hidden files" : `${ready.hidden.toLocaleString()} hidden ${ready.hidden === 1 ? "file" : "files"}`
  return (
    <Stack>
      <Text>
        {count} {ready.files === 1 ? "file" : "files"}, {size(ready.bytes)}, as one zip file.
      </Text>
      {(ready.hidden > 0 || ready.moreHidden) && (
        <Group justify="space-between">
          <Text size="sm" style={{ flex: "1 1 12rem" }}>
            {withHidden ? "Includes" : "Leaves out"} {hidden}, which can contain saved logins.
          </Text>
          <Button size="xs" variant="default" onClick={() => change(!withHidden)}>
            {withHidden ? "Leave out hidden files" : "Include hidden files"}
          </Button>
        </Group>
      )}
      {ready.leftOutCount > 0 && <LeftOut ready={ready} />}
      {progress.error ? (
        <Alert color="yellow" role="alert">
          <Stack gap="sm" align="flex-start">
            This isn't ready to download any more.
            <Button size="xs" variant="default" onClick={again}>
              Count again
            </Button>
          </Stack>
        </Alert>
      ) : (
        <>
          {download.problem ? (
            <NotDownloaded problem={download.problem} />
          ) : (
            <Sent progress={progress.data} total={ready.bytes} />
          )}
          {progress.data?.state !== "running" && (
            // A real link, because phones only save what someone tapped.
            <Button component="a" {...download.link}>
              {progress.data?.state === "done" || progress.data?.state === "cutOff" ? "Download again" : "Download"}
            </Button>
          )}
        </>
      )}
      <Text size="xs" c="dimmed">
        A download can have up to 10 GB of files. It is ready for 10 minutes.
      </Text>
    </Stack>
  )
}

function LeftOut({ ready: { leftOut, leftOutCount } }: { ready: Prepared }) {
  const more = leftOutCount - leftOut.length
  return (
    <Alert color="yellow" title={`${leftOutCount.toLocaleString()} can't be in the zip file`}>
      <ScrollArea.Autosize mah={160}>
        <List size="sm" style={{ overflowWrap: "anywhere" }}>
          {leftOut.map(({ name, why }, index) => (
            <List.Item key={index}>
              <bdi>{name}</bdi>: {why}
            </List.Item>
          ))}
          {more > 0 && <List.Item>and {more.toLocaleString()} more</List.Item>}
        </List>
      </ScrollArea.Autosize>
      <Text size="sm" mt="xs">
        A note in the zip file lists them too.
      </Text>
    </Alert>
  )
}

function Sent({ progress, total }: { progress: Progress | undefined; total: number }) {
  if (!progress || progress.state === "ready") return null
  if (progress.state === "cutOff")
    return (
      <Alert color="red" role="alert" title="The download was cut off">
        {progress.problem !== "Cut off." && `${progress.problem} `}The file on your device isn't complete. Delete it, and download it again.
      </Alert>
    )
  if (progress.state === "done")
    return (
      <Alert color={progress.leftOut ? "yellow" : "green"} role="status">
        {progress.leftOut
          ? `The server has sent everything but ${progress.leftOut.toLocaleString()}. A note in the zip file lists what is missing or not complete.`
          : "The server has sent all of it."}
      </Alert>
    )
  const percent = total ? Math.min(100, Math.floor((progress.bytes / total) * 100)) : 0
  return (
    <div>
      <Text size="sm" mb={4}>
        Downloading, {percent}%
      </Text>
      <Bar value={percent} aria-label="Progress of the download" />
    </div>
  )
}
