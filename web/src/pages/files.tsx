import {
  Alert,
  Anchor,
  Box,
  Breadcrumbs,
  Button,
  Center,
  CloseButton,
  FileButton,
  Group,
  Image,
  Loader,
  Paper,
  Progress as Bar,
  Stack,
  Table,
  Text,
  TextInput,
  Title,
} from "@mantine/core"
import { useDebouncedValue } from "@mantine/hooks"
import { IconFile, IconFolder, IconLink, IconQuestionMark } from "@tabler/icons-react"
import { keepPreviousData, useInfiniteQuery, useQuery } from "@tanstack/react-query"
import { type ReactNode, useMemo, useState } from "react"
import { Link, useParams, useSearchParams } from "react-router"

import { visible } from "../../../plugin/src/text"
import { type Machine, Problem, request, type Sandbox, type Session, useApi } from "../api"
import { type Colored, colorOf, useColors } from "../colors"
import {
  type Entry,
  filesApi,
  filesPage,
  type Folder,
  type Listing,
  readable,
  type Upload,
  useDownload,
  useUploads,
  type View,
} from "../files"
import { Loaded, NotDownloaded, Page, size, When } from "../parts"
import { DownloadFolder } from "./files-download"
import { RunButton, sleeps } from "./sandboxes"

const LINES_AT_ONCE = 1_000
/** The browser takes long to break longer ones into lines. */
const LONGEST_LINE = 10_000

/** Where on the page someone is. */
type Place = { sandbox: Sandbox; path: string; session: string | null; sessions: Session[] }

export function FilesPage() {
  const id = useParams().id ?? ""
  const sandbox = useApi<Sandbox>(`/sandboxes/${id}`, 2)
  return <Loaded query={sandbox}>{(sandbox) => <Files key={sandbox.id} sandbox={sandbox} />}</Loaded>
}

function Files({ sandbox }: { sandbox: Sandbox }) {
  const [asked] = useSearchParams()
  const machine = useApi<Machine>(`/machines/${sandbox.machineId}`)
  // To know their folders by more than a number.
  const sessions = useApi<Session[]>("/sessions", 30).data ?? []
  const uploads = useUploads(sandbox.id)
  const wanted = asked.get("path") || sandbox.workspace
  const path = wanted.startsWith("/") ? wanted : `${sandbox.workspace}/${wanted}`
  const session = asked.get("session")
  const place = { sandbox, path, session, sessions }
  // Looking at something wakes it up. A page that nobody touches doesn't, because it asks for nothing.
  const usable = (sandbox.state === "running" || sleeps(sandbox)) && machine.data?.state !== "offline"
  return (
    <Page
      title="Files"
      up={
        session
          ? [
              { to: "/sessions", label: "Sessions" },
              { to: `/sessions/${encodeURIComponent(session)}`, label: "Back to the session" },
            ]
          : [
              { to: "/", label: "Your machines" },
              { to: `/sandboxes/${sandbox.id}`, label: sandbox.name },
            ]
      }
    >
      {machine.isPending ? null : usable ? (
        <>
          {sleeps(sandbox) && (
            <Text size="sm" c="dimmed" role="status">
              {sandbox.state === "waking"
                ? "This sandbox is waking up. That takes a moment."
                : "This sandbox is asleep. It wakes up once you open something here."}
            </Text>
          )}
          <Path place={place} />
          <Uploads place={place} uploads={uploads} />
          <Shown key={path} place={place} upload={(files) => uploads.add(files, path)} />
        </>
      ) : (
        <NotRunning sandbox={sandbox} machine={machine.data} />
      )}
    </Page>
  )
}

function NotRunning({ sandbox, machine }: { sandbox: Sandbox; machine: Machine | undefined }) {
  const { state } = sandbox
  if (!machine) return <Text>You can't use the machine of this sandbox now, so you can't see its files either.</Text>
  if (machine.state === "offline")
    return <Text>This machine is offline. You can see the files again once it is back.</Text>
  if (state === "deleting") return <Text>This sandbox is being deleted, with all its files.</Text>
  if (state === "starting" || state === "stopping")
    return (
      <Group gap="xs">
        <Loader size="xs" />
        <Text>This sandbox is {state}.</Text>
      </Group>
    )
  return (
    <Stack align="flex-start">
      <Text>
        {state === "failed" ? "This sandbox has failed." : "This sandbox is stopped."} Start it to see its files.
      </Text>
      {(sandbox.problem || sandbox.stoppedBecause) && <Text c="dimmed">{sandbox.problem || sandbox.stoppedBecause}</Text>}
      <RunButton sandbox={sandbox} machine={machine} />
    </Stack>
  )
}

/** What the person calls a folder that belongs to one of their sessions. */
const sessionOf = ({ sandbox, sessions }: Place, path: string) => {
  const found = sessions.find((one) => one.sharesSandbox && one.sandboxId === sandbox.id && one.folder === path)
  return found && (found.title || "New session")
}

function Path({ place }: { place: Place }) {
  const parts = place.path.split("/").filter(Boolean)
  const all = [{ label: "Sandbox", path: "/" }]
  parts.forEach((part, index) => {
    const path = `/${parts.slice(0, index + 1).join("/")}`
    all.push({ label: sessionOf(place, path) ?? readable(part), path })
  })
  return (
    <Breadcrumbs component="nav" aria-label="Folder" separatorMargin={6} styles={{ root: { flexWrap: "wrap", rowGap: 4 } }}>
      {all.map(({ label, path }, index) => (
        <Anchor
          key={path}
          component={Link}
          to={filesPage(place.sandbox.id, path, place.session)}
          aria-current={index === all.length - 1 ? "page" : undefined}
          style={{ whiteSpace: "normal", overflowWrap: "anywhere" }}
        >
          <bdi>{label}</bdi>
        </Anchor>
      ))}
    </Breadcrumbs>
  )
}

/** Only a sandbox that is there and belongs to the person says 409, such as for a missing file. */
const lostAccess = (error: Error) => error instanceof Problem && error.status >= 400 && error.status < 500 && error.status !== 409

/** Someone may be reading, so what they see stays when looking again fails. */
const FromBefore = ({ problem, title = "This is how it was before" }: { problem: string; title?: string }) => (
  <Alert color="yellow" role="alert" title={title}>
    {problem}
  </Alert>
)

/** A folder, or whatever else is there. */
function Shown({ place, upload }: { place: Place; upload: (files: File[]) => void }) {
  const { sandbox, path } = place
  const [hidden, setHidden] = useState(false)
  const [text, setText] = useState("")
  const [search] = useDebouncedValue(text, 300)
  const listing = useInfiniteQuery({
    queryKey: ["files", sandbox.id, path, hidden, search],
    queryFn: ({ pageParam: last }) =>
      request<Listing>(
        "GET",
        filesApi(sandbox.id, "", {
          path,
          search,
          hidden: String(hidden),
          ...(last ? { after: last.path, afterFolder: String(last.kind === "folder") } : {}),
        }),
      ),
    initialPageParam: undefined as Entry | undefined,
    getNextPageParam: (last) => ("file" in last || !last.more ? undefined : last.entries.at(-1)),
    placeholderData: keepPreviousData,
    // Someone may be reading.
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  })
  const pages = listing.data?.pages ?? []
  const [first] = pages
  const { error } = listing
  if (error && (!first || lostAccess(error)))
    return (
      <Alert color="yellow" role="alert">
        <Stack gap="sm" align="flex-start">
          {error.message}
          <Button size="xs" variant="default" onClick={() => listing.refetch()} loading={listing.isFetching}>
            Try again
          </Button>
        </Stack>
      </Alert>
    )
  if (!first)
    return (
      <Center py="xl">
        <Loader aria-label="Loading" />
      </Center>
    )
  if ("file" in first)
    return <FileView place={place} entry={first.file} problem={error?.message} lookAgain={listing.refetch} />
  const entries = (pages as Folder[]).flatMap(({ entries }) => entries)
  const { total } = first
  return (
    <Stack>
      <Group gap="xs">
        <TextInput
          aria-label="Search in this folder"
          placeholder="Search in this folder"
          value={text}
          onChange={(event) => setText(event.currentTarget.value)}
          style={{ flex: "1 1 12rem" }}
          autoCapitalize="none"
          autoCorrect="off"
          autoComplete="off"
          spellCheck={false}
          maxLength={200}
        />
        <Button variant="default" onClick={() => listing.refetch()} loading={listing.isRefetching}>
          Refresh
        </Button>
        <DownloadFolder sandbox={sandbox.id} path={path} />
        <FileButton onChange={upload} multiple>
          {(props) => <Button {...props}>Upload files</Button>}
        </FileButton>
      </Group>
      <Text size="sm" c="dimmed">
        Uploads go into this folder. A file can have up to 1 GB.
      </Text>
      {error && <FromBefore problem={error.message} title={listing.isFetchNextPageError ? "No more could be loaded" : undefined} />}
      {(hidden || first.hidden > 0) && (
        <Group gap="xs">
          <Text size="sm">
            {hidden
              ? "Hidden files are shown. They can contain saved logins."
              : first.hidden === 1
                ? "1 hidden file or folder. It can contain saved logins."
                : `${first.hidden.toLocaleString()} hidden files and folders. They can contain saved logins.`}
          </Text>
          <Button size="compact-xs" variant="default" onClick={() => setHidden(!hidden)} aria-label={`${hidden ? "Hide" : "Show"} hidden files`}>
            {hidden ? "Hide" : "Show"}
          </Button>
        </Group>
      )}
      {entries.length === 0 ? (
        <Text c="dimmed">{search ? "Nothing here has that in its name." : "Nothing to show in this folder."}</Text>
      ) : (
        <Table verticalSpacing="xs" layout="fixed" aria-label="Files">
          <Table.Thead>
            <Table.Tr>
              <Table.Th>Name</Table.Th>
              <Table.Th w={90}>Size</Table.Th>
              <Table.Th w={190} visibleFrom="sm">
                Changed
              </Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {entries.map((entry) => (
              <Row key={entry.path} place={place} entry={entry} />
            ))}
          </Table.Tbody>
        </Table>
      )}
      {(listing.hasNextPage || total > entries.length) && (
        <Group>
          <Text size="sm" c="dimmed">
            {entries.length.toLocaleString()} of {total.toLocaleString()}
          </Text>
          {listing.hasNextPage && (
            <Button size="xs" variant="default" onClick={() => listing.fetchNextPage()} loading={listing.isFetchingNextPage}>
              Show more
            </Button>
          )}
        </Group>
      )}
    </Stack>
  )
}

const LOOKS = {
  file: { icon: IconFile, label: "File" },
  folder: { icon: IconFolder, label: "Folder" },
  link: { icon: IconLink, label: "Link" },
  other: { icon: IconQuestionMark, label: "Something else" },
  missing: { icon: IconQuestionMark, label: "Missing" },
}

function Row({ place, entry }: { place: Place; entry: Entry }) {
  const { icon: Icon, label } = LOOKS[entry.kind]
  // A link shows what it leads to, if there is anything.
  const changedAt = entry.targetKind === "missing" ? null : entry.changedAt
  const session = sessionOf(place, entry.path)
  return (
    <Table.Tr>
      <Table.Td>
        <Group gap="xs" wrap="nowrap" align="flex-start">
          <Box c="dimmed" lh={0} mt={3} style={{ flexShrink: 0 }}>
            <Icon size={18} stroke={1.6} role="img" aria-label={label} />
          </Box>
          <div style={{ overflowWrap: "anywhere", minWidth: 0 }}>
            <Anchor component={Link} to={filesPage(place.sandbox.id, entry.path, place.session)}>
              <bdi>{entry.name}</bdi>
            </Anchor>
            {session && (
              <Text size="xs" c="dimmed">
                Session: {session}
              </Text>
            )}
            <LeadsTo entry={entry} />
            {changedAt && (
              <Text size="xs" c="dimmed" hiddenFrom="sm">
                <When at={changedAt} />
              </Text>
            )}
          </div>
        </Group>
      </Table.Td>
      <Table.Td>{(entry.targetKind ?? entry.kind) === "file" && size(entry.bytes)}</Table.Td>
      <Table.Td visibleFrom="sm">{changedAt && <When at={changedAt} />}</Table.Td>
    </Table.Tr>
  )
}

function LeadsTo({ entry }: { entry: Entry }) {
  if (entry.kind !== "link") return null
  return (
    <Text size="xs" c="dimmed">
      Link to <bdi>{entry.target}</bdi>
      {entry.targetKind === "missing" && ", which doesn't exist"}
    </Text>
  )
}

function FileView(props: {
  place: Place
  entry: Entry
  /** Why the page couldn't look again at what is there. */
  problem: string | undefined
  lookAgain: () => void
}) {
  const { place, entry } = props
  const { sandbox, path } = place
  const isFile = (entry.targetKind ?? entry.kind) === "file"
  const view = useQuery({
    queryKey: ["files", sandbox.id, path, "view"],
    queryFn: () => request<View>("GET", filesApi(sandbox.id, "/view", { path })),
    enabled: isFile,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  })
  const download = useDownload(filesApi(sandbox.id, "/download", { path }))
  const refresh = () => {
    props.lookAgain()
    view.refetch()
  }
  const failed = view.error && (!view.data || lostAccess(view.error)) ? view.error.message : undefined
  const before = props.problem ?? (failed ? undefined : view.error?.message)
  // It may be another one than when the page opened.
  const file = view.data?.file ?? entry
  if (entry.targetKind === "missing")
    return (
      <div>
        <LeadsTo entry={entry} />
      </div>
    )
  return (
    <Stack>
      <Group justify="space-between">
        <div style={{ flex: "1 1 14rem", minWidth: 0 }}>
          <Title order={2} size="h4" style={{ overflowWrap: "anywhere" }}>
            <bdi>{entry.name}</bdi>
          </Title>
          <LeadsTo entry={entry} />
          <Text size="sm" c="dimmed">
            {isFile && size(file.bytes)}
            {isFile && file.changedAt && " · "}
            {file.changedAt && <When at={file.changedAt} />}
          </Text>
        </div>
        {isFile && (
          <Group gap="xs">
            <Button size="xs" variant="default" onClick={refresh} loading={view.isRefetching}>
              Refresh
            </Button>
            <Button size="xs" component="a" {...download.link}>
              Download
            </Button>
          </Group>
        )}
      </Group>
      <NotDownloaded problem={download.problem} />
      {/* Says each thing only once. */}
      {before && before !== download.problem && before !== failed && <FromBefore problem={before} />}
      {!isFile ? (
        <Text>This is neither a file nor a folder, so there is nothing to show or download.</Text>
      ) : failed ? (
        <Alert color="yellow" role="alert">
          {failed}
        </Alert>
      ) : view.data ? (
        <Contents sandbox={sandbox.id} path={path} view={view.data} />
      ) : (
        <Loader size="sm" aria-label="Loading" />
      )}
    </Stack>
  )
}

function Contents({ sandbox, path, view }: { sandbox: string; path: string; view: View }) {
  const [broken, setBroken] = useState(false)
  const { file, text, picture } = view
  if (text === "") return <Text c="dimmed">This file is empty.</Text>
  if (text !== undefined)
    return (
      <>
        {!view.exact && (
          <Alert color="yellow">Some of this file isn't text. � stands for that. Download it to get exactly what it has.</Alert>
        )}
        <Code name={file.name} text={text} />
      </>
    )
  if (picture && !broken)
    return (
      <Image
        // Another one has to load after a change.
        key={file.version}
        src={`/api${filesApi(sandbox, "/picture", { path, version: file.version })}`}
        alt={file.name}
        onError={() => setBroken(true)}
        w="auto"
        h="auto"
        maw="100%"
        mah="75vh"
        fit="contain"
        style={{ alignSelf: "flex-start" }}
      />
    )
  return <Text>{picture ? "This picture can't be shown." : view.nothing} Download it to open it on your device.</Text>
}

/** Comes from the sandbox, so it is only ever text, and shows what would hide in it. */
function Code({ name, text }: { name: string; text: string }) {
  const [most, setMost] = useState(LINES_AT_ONCE)
  // The page shows the ends of lines from Windows like all others.
  const plain = useMemo(() => text.replaceAll("\r\n", "\n"), [text])
  const lines = useMemo(() => (plain.endsWith("\n") ? plain.slice(0, -1) : plain).split("\n"), [plain])
  const colored = useColors(name, plain)
  const width = `${String(lines.length).length}ch`
  return (
    <>
      <Paper withBorder>
        <Box component="pre" ff="monospace" fz="xs" m={0} py="xs" tabIndex={0} aria-label="Contents" data-colored={Boolean(colored)}>
          {lines.slice(0, most).map((line, index) => (
            <Group key={index} gap="sm" px="sm" wrap="nowrap" align="flex-start">
              <Text span inherit c="dimmed" ta="right" miw={width} style={{ flexShrink: 0, userSelect: "none", WebkitUserSelect: "none" }}>
                {index + 1}
              </Text>
              <Box component="span" style={{ flex: 1, minWidth: 0, whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
                <Line text={line} parts={colored?.[index]} />
                {"\n"}
              </Box>
            </Group>
          ))}
        </Box>
      </Paper>
      {lines.length > most && (
        <Group>
          <Text size="sm" c="dimmed">
            {most.toLocaleString()} of {lines.length.toLocaleString()} lines
          </Text>
          <Button size="xs" variant="default" onClick={() => setMost(most + LINES_AT_ONCE)}>
            Show more lines
          </Button>
        </Group>
      )}
    </>
  )
}

function Line({ text, parts }: { text: string; parts: Colored[number] | undefined }): ReactNode {
  if (text.length > LONGEST_LINE)
    return (
      <>
        {visible(text.slice(0, LONGEST_LINE))}
        <Text span inherit c="dimmed">
          {` This line has ${(text.length - LONGEST_LINE).toLocaleString()} more characters. Download the file to see them.`}
        </Text>
      </>
    )
  if (!parts) return visible(text)
  return parts.map(([part, kind], index) => (
    <span key={index} style={{ color: colorOf(kind) }}>
      {visible(part)}
    </span>
  ))
}

function Uploads({ place, uploads: { uploads, answer, retry, cancel, clear } }: { place: Place; uploads: ReturnType<typeof useUploads> }) {
  if (uploads.length === 0) return null
  const isOpen = ({ state }: Upload) => ["waiting", "sending", "asks"].includes(state)
  const note = uploads.some(isOpen)
    ? "Uploads stop if you leave the files of this sandbox."
    : uploads.some(canRetry) && "You can try again until you leave the files of this sandbox."
  return (
    <Paper withBorder component="section" aria-label="Uploads" p="md">
      <Group justify="space-between" mb="xs">
        <Text fw={500}>Uploads</Text>
        {!uploads.every(isOpen) && (
          <Button size="compact-xs" variant="default" onClick={clear}>
            Clear finished
          </Button>
        )}
      </Group>
      {note && (
        <Text size="sm" c="dimmed" mb="xs">
          {note}
        </Text>
      )}
      <Stack gap="sm">
        {uploads.map((upload) => (
          <UploadView
            key={upload.id}
            upload={upload}
            elsewhere={upload.folder !== place.path}
            answer={(choice) => answer(upload.id, choice)}
            retry={() => retry(upload.id)}
            cancel={() => cancel(upload.id)}
          />
        ))}
      </Stack>
    </Paper>
  )
}

const canRetry = ({ state, again }: Upload) => state === "failed" && Boolean(again)

function UploadView(props: {
  upload: Upload
  elsewhere: boolean
  answer: (choice: NonNullable<Upload["choice"]>) => void
  retry: () => void
  cancel: () => void
}) {
  const { upload, answer, retry, cancel } = props
  const { file, state, sent, exists, problem } = upload
  const name = visible(file.name)
  const percent = file.size ? Math.min(100, Math.floor((sent / file.size) * 100)) : 0
  const says = {
    waiting: "Waiting",
    // The sandbox still has to write the last part.
    sending: percent < 100 ? `${percent}% of ${size(file.size)}` : "Finishing",
    asks: "",
    done: upload.name && upload.name !== name ? `Uploaded as ${upload.name}` : "Uploaded",
    failed: problem,
    canceled: "Canceled",
  }[state]
  return (
    <Box role="group" aria-label={name}>
      <Group justify="space-between" wrap="nowrap" align="flex-start">
        <div style={{ minWidth: 0, overflowWrap: "anywhere" }}>
          <Text size="sm">
            <bdi>{name}</bdi>
          </Text>
          {props.elsewhere && (
            <Text size="xs" c="dimmed">
              In {readable(upload.folder)}
            </Text>
          )}
          {says && (
            <Text size="xs" c={state === "failed" ? "var(--mantine-color-red-text)" : "dimmed"} role={state === "failed" ? "alert" : undefined}>
              {says}
            </Text>
          )}
        </div>
        {(state === "waiting" || state === "sending") && <CloseButton size="sm" onClick={cancel} aria-label={`Cancel ${name}`} />}
        {canRetry(upload) && (
          <Button size="compact-xs" variant="default" style={{ flexShrink: 0 }} onClick={retry}>
            Try again
          </Button>
        )}
      </Group>
      {state === "sending" && <Bar value={percent} mt={4} aria-label={`Progress of ${name}`} />}
      {state === "asks" && exists && (
        <Stack gap={6} mt={4}>
          <Text size="sm">
            There is already a file with this name ({size(exists.bytes)}
            {exists.changedAt && (
              <>
                , changed <When at={exists.changedAt} />
              </>
            )}
            ).
            {upload.mayBeThere && " Your last attempt may have arrived after all. Look in the folder before you choose."}
          </Text>
          <Group gap="xs">
            <Button size="xs" variant="default" onClick={() => answer({ keepBoth: "true" })}>
              Keep both
            </Button>
            <Button size="xs" variant="default" color="red" onClick={() => answer({ replace: exists.version })}>
              Replace
            </Button>
            <Button size="xs" variant="default" onClick={cancel}>
              Skip
            </Button>
          </Group>
        </Stack>
      )}
    </Box>
  )
}
