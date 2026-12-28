import { ActionIcon, Button, Group, Menu, Paper, Progress, Stack, Text } from "@mantine/core"
import { IconFile, IconPaperclip, IconPhoto, IconX } from "@tabler/icons-react"
import { type ClipboardEvent, useEffect, useRef, useState } from "react"

import { inLine } from "../../../plugin/src/text"
import { size } from "../parts"
import { dropped, type PromptFiles } from "../prompt-files"

/**
 * An iPhone turns its photos into JPEGs for a page that names the kinds it takes. A page that
 * takes any file gets them as they are, and no AI service opens those.
 */
const PICTURES = "image/jpeg,image/png,image/gif,image/webp"

/** The button that adds files. */
export function AddFiles({ files, labeled }: { files: PromptFiles; labeled?: boolean }) {
  const pictures = useRef<HTMLInputElement>(null)
  const any = useRef<HTMLInputElement>(null)
  const input = (ref: typeof any, accept?: string) => (
    <input
      ref={ref}
      type="file"
      multiple
      hidden
      accept={accept}
      onChange={({ currentTarget }) => {
        files.add([...(currentTarget.files ?? [])])
        // The same one can be chosen again.
        currentTarget.value = ""
      }}
    />
  )
  return (
    <>
      {input(pictures, PICTURES)}
      {input(any)}
      <Menu position="top-start">
        <Menu.Target>
          {labeled ? (
            <Button variant="default" size="xs" leftSection={<IconPaperclip size={16} />}>
              Add files
            </Button>
          ) : (
            <ActionIcon variant="subtle" color="gray" size={36} aria-label="Add files" title="Add files">
              <IconPaperclip size={20} />
            </ActionIcon>
          )}
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Item leftSection={<IconPhoto size={16} />} onClick={() => pictures.current?.click()}>
            Pictures
          </Menu.Item>
          <Menu.Item leftSection={<IconFile size={16} />} onClick={() => any.current?.click()}>
            Any files
          </Menu.Item>
        </Menu.Dropdown>
      </Menu>
    </>
  )
}

/** The files that go with a prompt. Dropping more anywhere on the page adds them. */
export function FileList({ files }: { files: PromptFiles }) {
  const isOver = useDrop(files)
  if (!files.files.length && !files.problem && !isOver) return null
  return (
    <Stack gap={6}>
      {isOver && (
        <Paper bg="var(--mantine-primary-color-light)" p="xs" ta="center">
          <Text size="sm">Drop files here to add them to your prompt</Text>
        </Paper>
      )}
      {files.files.length > 0 && (
        <Group gap={6} role="list" aria-label="Files of this prompt">
          {files.files.map(({ id, file, state, sent, problem, again }) => (
            <Paper key={id} role="listitem" withBorder pl="xs" pr={4} py={4} maw="100%">
              <Group gap={6} wrap="nowrap">
                <FileIcon isPicture={file.type.startsWith("image/")} />
                <Stack gap={2} miw={0}>
                  <Text size="sm" truncate maw={220}>
                    {inLine(file.name)}
                  </Text>
                  {state === "failed" ? (
                    <Text size="xs" c="red" role="alert">
                      {problem}
                    </Text>
                  ) : state === "done" ? (
                    <Text size="xs" c="dimmed">
                      {size(file.size)}
                    </Text>
                  ) : (
                    <Progress value={file.size ? (sent / file.size) * 100 : 0} size="xs" my={6} aria-label="Sent" />
                  )}
                </Stack>
                {state === "failed" && again && (
                  <Button size="compact-xs" variant="default" style={{ flexShrink: 0 }} onClick={() => files.retry(id)}>
                    Try again
                  </Button>
                )}
                <ActionIcon
                  variant="subtle"
                  color="gray"
                  size={32}
                  aria-label={`Remove ${inLine(file.name)}`}
                  onClick={() => files.remove(id)}
                >
                  <IconX size={16} />
                </ActionIcon>
              </Group>
            </Paper>
          ))}
        </Group>
      )}
      {files.problem && (
        <Text c="red" size="sm" role="alert">
          {files.problem}
        </Text>
      )}
    </Stack>
  )
}

export const FileIcon = ({ isPicture }: { isPicture: boolean }) => {
  const Icon = isPicture ? IconPhoto : IconFile
  return <Icon size={16} style={{ flexShrink: 0 }} color="var(--mantine-color-dimmed)" />
}

/** For a text field. Leaves text alone, also if there is a picture of it, as office programs add. */
export const pasteFiles = (files: PromptFiles) => (event: ClipboardEvent) => {
  const { files: pasted } = event.clipboardData
  if (!pasted.length || event.clipboardData.getData("text/plain")) return
  event.preventDefault()
  files.add([...pasted])
}

/** Returns whether someone holds files over the page. A browser would open them otherwise. */
function useDrop(files: PromptFiles) {
  const [isOver, setOver] = useState(false)
  const latest = useRef(files)
  latest.current = files
  useEffect(() => {
    const stop = new AbortController()
    const on = (name: "dragover" | "dragleave" | "drop", hear: (event: DragEvent) => void) =>
      window.addEventListener(
        name,
        (event) => {
          if (event.dataTransfer?.types.includes("Files")) hear(event)
        },
        { signal: stop.signal },
      )
    on("dragover", (event) => {
      event.preventDefault()
      setOver(true)
    })
    // Without a target, they left the window.
    on("dragleave", ({ relatedTarget }) => relatedTarget || setOver(false))
    on("drop", (event) => {
      event.preventDefault()
      setOver(false)
      const found = dropped(event.dataTransfer!)
      if (typeof found === "string") latest.current.refuse(found)
      else latest.current.add(found)
    })
    return () => stop.abort()
  }, [])
  return isOver
}
