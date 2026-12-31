import {
  Alert,
  Anchor,
  Badge,
  Breadcrumbs,
  Button,
  Center,
  Code,
  Container,
  CopyButton,
  Group,
  Loader,
  NumberInput,
  type NumberInputProps,
  Paper,
  Progress,
  Stack,
  Table,
  Text,
  TextInput,
  Title,
} from "@mantine/core"
import { useDocumentTitle } from "@mantine/hooks"
import { modals } from "@mantine/modals"
import type { UseQueryResult } from "@tanstack/react-query"
import { type ReactNode, useState } from "react"
import { Link } from "react-router"

import { bytes, size } from "../../plugin/src/text"
import { Problem } from "./api"

export { bytes, size }

/** How much of a computer's processors something may use. */
export const cores = (count: number) => `${count} ${unitOf(count)}`
const unitOf = (count: number) => (count === 1 ? "core" : "cores")

/** Says what it counts, because CPU could also be a share in percent. */
export const CoresInput = ({ value, ...rest }: NumberInputProps) => (
  <NumberInput {...rest} value={value} suffix={` ${unitOf(Number(value))}`} />
)

export function Page(props: {
  title: string
  about?: ReactNode
  up?: { to: string; label: string }[]
  action?: ReactNode
  /** Uses all of the window, and not only what is easy to read. */
  wide?: boolean
  children: ReactNode
}) {
  useDocumentTitle(`${props.title} · OpenCode Swarm`)
  return (
    <Container size="md" fluid={props.wide ?? false} p={0} mx={0}>
      <Stack gap="lg">
        <div>
          {props.up && (
            <Breadcrumbs mb={6} fz="sm">
              {props.up.map(({ to, label }) => (
                <Anchor key={to} component={Link} to={to} size="sm">
                  {label}
                </Anchor>
              ))}
            </Breadcrumbs>
          )}
          <Group justify="space-between" align="center">
            <Title order={1} size="h2" style={{ overflowWrap: "anywhere" }}>
              {props.title}
            </Title>
            {props.action}
          </Group>
          {props.about && (
            <Text component="div" c="dimmed" mt={4}>
              {props.about}
            </Text>
          )}
        </div>
        {props.children}
      </Stack>
    </Container>
  )
}

export function Section({ title, about, action, children }: {
  title: string
  about?: ReactNode
  action?: ReactNode
  children: ReactNode
}) {
  return (
    <Paper component="section" withBorder p="lg" aria-label={title}>
      <Group justify="space-between" mb={about ? 4 : "md"} align="center">
        <Title order={2} size="h4">
          {title}
        </Title>
        {action}
      </Group>
      {about && (
        <Text c="dimmed" size="sm" mb="md">
          {about}
        </Text>
      )}
      {children}
    </Paper>
  )
}

/** One setting with its explanation on the left and control on the right. */
export function Setting({ title, about, children }: { title: string; about: ReactNode; children: ReactNode }) {
  return (
    <Group justify="space-between" align="center" py="sm" style={{ columnGap: "var(--mantine-spacing-xl)", rowGap: "var(--mantine-spacing-xs)" }}>
      <div style={{ flex: "1 1 16rem" }}>
        <Text fw={500}>{title}</Text>
        <Text size="sm" c="dimmed">
          {about}
        </Text>
      </div>
      {children}
    </Group>
  )
}

/** Shows the data once it has loaded, and explains when it can't. */
export function Loaded<T>({ query, children }: { query: UseQueryResult<T>; children: (data: T) => ReactNode }) {
  // Keep showing earlier data through a brief problem, but not after losing access.
  const gone = query.error instanceof Problem && query.error.status >= 400 && query.error.status < 500
  if (query.data !== undefined && !gone) return children(query.data)
  if (query.isPending)
    return (
      <Center py="xl">
        <Loader aria-label="Loading" />
      </Center>
    )
  if (query.error instanceof Problem && query.error.status === 404) return <NotFound />
  return <Trouble error={query.error} retry={() => query.refetch()} />
}

export function Trouble({ error, retry }: { error: Error | null; retry: () => void }) {
  return (
    <Alert color="red" title="This page can't load right now" maw={480} m="md">
      <Stack gap="sm" align="flex-start">
        {error?.message}
        <Button size="xs" variant="default" onClick={retry}>
          Try again
        </Button>
      </Stack>
    </Alert>
  )
}

export function NotFound() {
  return (
    <Page title="Page not found" about="Check the address, or ask an administrator if you should have access.">
      <div>
        <Button component={Link} to="/" variant="default">
          Go to your machines
        </Button>
      </div>
    </Page>
  )
}

/** Why a download didn't start. */
export const NotDownloaded = ({ problem }: { problem: string | undefined }) =>
  problem && (
    <Alert color="yellow" role="alert" title="Nothing was downloaded">
      {problem}
    </Alert>
  )

export const Empty = ({ children }: { children: ReactNode }) => (
  <Text c="dimmed" py="sm">
    {children}
  </Text>
)

/** A table. On narrow screens it scrolls sideways below `minWidth`, and shows a scrollbar then. */
export function List({ head, minWidth = 280, children }: { head: string[]; minWidth?: number; children: ReactNode }) {
  return (
    <Table.ScrollContainer minWidth={minWidth} scrollAreaProps={{ type: "auto", offsetScrollbars: "present" }}>
      <Table verticalSpacing="sm">
        <Table.Thead>
          <Table.Tr>
            {head.map((label, n) => (
              <Table.Th key={n}>{label}</Table.Th>
            ))}
          </Table.Tr>
        </Table.Thead>
        <Table.Tbody>{children}</Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  )
}

export function Facts({ facts }: { facts: [string, ReactNode][] }) {
  return (
    <Table variant="vertical" layout="fixed" withTableBorder>
      <Table.Tbody>
        {facts.map(([label, value]) => (
          <Table.Tr key={label}>
            <Table.Th w={160}>{label}</Table.Th>
            <Table.Td>{value}</Table.Td>
          </Table.Tr>
        ))}
      </Table.Tbody>
    </Table>
  )
}

export const Online = ({ online }: { online: boolean }) => (
  <Badge variant="light" color={online ? "green" : "gray"}>
    {online ? "Online" : "Offline"}
  </Badge>
)

const FORMAT = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" })

export const When = ({ at }: { at: string | Date }) => (
  <time dateTime={new Date(at).toISOString()}>{FORMAT.format(new Date(at))}</time>
)

const percent = (used: number, total: number) => (total > 0 ? Math.round((used / total) * 100) : 0)

/** How full something is. Stands out when little is left. */
export function Gauge(props: { label: string; used: number; total: number; about?: string; compact?: boolean }) {
  const value = percent(props.used, props.total)
  const color = value >= 90 ? "red" : value >= 75 ? "yellow" : "indigo"
  const bar = <Progress value={value} color={color} size={props.compact ? "sm" : "md"} aria-label={props.label} />
  if (props.compact)
    return (
      <Stack gap={4} miw={64}>
        <Text size="sm">{value}%</Text>
        {bar}
      </Stack>
    )
  return (
    <div>
      <Group justify="space-between" mb={6} gap="xs">
        <Text size="sm" fw={500} style={{ overflowWrap: "anywhere" }}>
          {props.label}
        </Text>
        <Text size="sm" c="dimmed">
          {props.about ?? `${bytes(props.used)} of ${bytes(props.total)}`} · {value}%
        </Text>
      </Group>
      {bar}
    </div>
  )
}

/** Asks before doing something that can't easily be undone. `harmless` is for what loses nothing. */
export const confirm = (options: { title: string; text: ReactNode; action: string; run: () => void; harmless?: boolean }) =>
  modals.openConfirmModal({
    title: options.title,
    children: <Text size="sm">{options.text}</Text>,
    labels: { confirm: options.action, cancel: "Cancel" },
    confirmProps: options.harmless ? {} : { color: "red" },
    onConfirm: options.run,
  })

/** Shows something secret that the server won't show again. */
export const reveal = (options: { title: string; about: ReactNode; items: { label: string; value: string }[]; more?: ReactNode }) =>
  modals.open({
    title: options.title,
    size: "lg",
    closeOnClickOutside: false,
    children: (
      <Stack>
        <Text size="sm">{options.about}</Text>
        {options.items.map((item) => (
          <ToCopy key={item.label} {...item} />
        ))}
        {options.more}
        <Group justify="flex-end">
          <Button onClick={() => modals.closeAll()}>Done</Button>
        </Group>
      </Stack>
    ),
  })

export const ToCopy = ({ label, value }: { label: string; value: string }) => (
  <div>
    <Group justify="space-between" mb={4} wrap="nowrap">
      <Text size="sm" fw={500}>
        {label}
      </Text>
      <CopyButton value={value}>
        {({ copied, copy }) => (
          <Button size="compact-xs" variant="subtle" onClick={copy} aria-label={`Copy ${label.toLowerCase()}`}>
            {copied ? "Copied" : "Copy"}
          </Button>
        )}
      </CopyButton>
    </Group>
    <Code block style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
      {value}
    </Code>
  </div>
)

/** Without the slash at the end, which nobody types. */
export const withoutSlash = (address: string) => address.replace(/\/$/, "")

/** A small form with one text field, which shows the server's objection. */
export function NameForm(props: {
  label: string
  button: string
  initial?: string
  description?: string
  placeholder?: string
  maxLength?: number
  save: (name: string) => Promise<unknown>
  children?: ReactNode
}) {
  const [name, setName] = useState(props.initial ?? "")
  const [error, setError] = useState<string>()
  const [saving, setSaving] = useState(false)
  return (
    <form
      onSubmit={async (event) => {
        event.preventDefault()
        setSaving(true)
        try {
          await props.save(name)
        } catch (problem) {
          setError((problem as Error).message)
          setSaving(false)
        }
      }}
    >
      <Stack>
        <TextInput
          label={props.label}
          description={props.description}
          placeholder={props.placeholder}
          value={name}
          error={error}
          onChange={(event) => {
            setName(event.currentTarget.value)
            setError(undefined)
          }}
          required
          maxLength={props.maxLength ?? 60}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          data-autofocus
        />
        {props.children}
        <Group justify="flex-end">
          <Button type="submit" loading={saving}>
            {props.button}
          </Button>
        </Group>
      </Stack>
    </form>
  )
}

export const openForm = (title: string, form: ReactNode) => modals.open({ title, children: form })
