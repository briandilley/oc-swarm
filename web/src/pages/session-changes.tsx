import { Alert, Anchor, Badge, Box, Button, Drawer, Group, Loader, Stack, Text } from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import { IconFileDiff, IconFileMinus, IconFilePlus } from "@tabler/icons-react"
import { useMutation } from "@tanstack/react-query"
import { useState } from "react"
import { Link } from "react-router"

import { instead, KINDS, leftOut, notShown } from "../../../plugin/src/changes"
import { inLine, visible } from "../../../plugin/src/text"
import { type ChangedFile, type Changes, request, type Session } from "../api"
import { filesPage, inFolder } from "../files"
import { Expandable } from "./session-items"

const LINES_AT_ONCE = 1_000

/** Opens what is different in the sandbox since the session started. */
export function ChangesButton({ session }: { session: Session }) {
  const [opened, { open, close }] = useDisclosure()
  // Not kept, because the agent may change more at any time.
  const compare = useMutation<Changes, Error>({
    mutationFn: () => request("POST", `/sessions/${session.id}/changes`),
  })
  const show = () => {
    open()
    compare.mutate()
  }
  return (
    <>
      <Button size="xs" variant="default" onClick={show}>
        Show changes
      </Button>
      <Drawer
        opened={opened}
        onClose={close}
        position="right"
        size="xl"
        title="Changes in the sandbox"
        closeButtonProps={{ "aria-label": "Close" }}
      >
        <Stack gap="sm">
          <Group justify="space-between">
            <Text size="sm" c="dimmed" style={{ flex: 1 }}>
              Compared with the files when this session started.
            </Text>
            <Button size="xs" variant="default" onClick={() => compare.mutate()} loading={compare.isPending}>
              Refresh
            </Button>
          </Group>
          {compare.error && (
            <Alert color="yellow" role="alert">
              {compare.error.message}
            </Alert>
          )}
          {compare.data ? <Files session={session} changes={compare.data} /> : compare.isPending && <Loader size="sm" aria-label="Loading" />}
        </Stack>
      </Drawer>
    </>
  )
}

function Files({ session, changes: { files, more, ignored } }: { session: Session; changes: Changes }) {
  return (
    <>
      {files.length === 0 && <Text>Nothing changed.</Text>}
      {files.map((file) => (
        <FileView key={file.path} session={session} file={file} />
      ))}
      {more > 0 && <Text size="sm">{notShown(more, "Open the sandbox")}</Text>}
      {ignored > 0 && (
        <Text size="sm" c="dimmed">
          {leftOut(ignored)}
        </Text>
      )}
    </>
  )
}

const LOOKS = {
  new: { color: "green", icon: IconFilePlus },
  changed: { color: "blue", icon: IconFileDiff },
  deleted: { color: "red", icon: IconFileMinus },
}

function FileView({ session, file }: { session: Session; file: ChangedFile }) {
  const { color, icon: Icon } = LOOKS[file.kind]
  return (
    <Expandable
      icon={<Icon size={16} />}
      label={
        <Text span inherit ff="monospace" fz="xs">
          {inLine(file.path)}
        </Text>
      }
      busy={false}
      badge={
        <Group gap={6} wrap="nowrap">
          {file.added > 0 && (
            <Text size="xs" c="green">
              +{file.added}
            </Text>
          )}
          {file.removed > 0 && (
            <Text size="xs" c="red">
              −{file.removed}
            </Text>
          )}
          <Badge variant="light" color={color} style={{ flexShrink: 0 }}>
            {KINDS[file.kind]}
          </Badge>
        </Group>
      }
    >
      <Text size="xs" c="dimmed" px="sm" pt="xs" style={{ overflowWrap: "anywhere" }}>
        {inLine(file.path)}
        {file.kind !== "deleted" && session.sandboxId && (
          <>
            {" · "}
            <Anchor component={Link} to={filesPage(session.sandboxId, inFolder(session.folder, file.path), session.id)}>
              Open file
            </Anchor>
          </>
        )}
      </Text>
      {file.patch ? (
        <Patch patch={file.patch} />
      ) : (
        <Text size="sm" px="sm" py="xs">
          {instead(file)}
        </Text>
      )}
    </Expandable>
  )
}

const BACKGROUNDS: Record<string, string> = {
  "+": "var(--mantine-color-green-light)",
  "-": "var(--mantine-color-red-light)",
}

/** The sandbox wrote it, so it is only ever text. */
function Patch({ patch }: { patch: string }) {
  const [most, setMost] = useState(LINES_AT_ONCE)
  const lines = patch.split("\n")
  return (
    <>
      <Box component="pre" ff="monospace" fz="xs" m={0} py="xs" tabIndex={0} aria-label="Changed lines">
        {lines.slice(0, most).map((line, index) => (
          <Box
            key={index}
            px="sm"
            bg={BACKGROUNDS[line[0] ?? ""]}
            c={line.startsWith("@@") || line.startsWith("\\") ? "dimmed" : undefined}
            style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
          >
            {visible(line)}
          </Box>
        ))}
      </Box>
      {lines.length > most && (
        <Button size="xs" variant="subtle" m="xs" onClick={() => setMost(most + LINES_AT_ONCE)}>
          Show more lines
        </Button>
      )}
    </>
  )
}
