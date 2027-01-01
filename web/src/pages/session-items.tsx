import {
  Alert,
  Anchor,
  Badge,
  Box,
  Collapse,
  Group,
  Loader,
  Paper,
  ScrollArea,
  Stack,
  Text,
  Typography,
  UnstyledButton,
} from "@mantine/core"
import { useDisclosure } from "@mantine/hooks"
import {
  IconBulb,
  IconChevronRight,
  IconFilePencil,
  IconFileText,
  IconRobot,
  IconSearch,
  IconTerminal2,
  IconTool,
} from "@tabler/icons-react"
import { memo, type ReactNode } from "react"
import Markdown, { type Components } from "react-markdown"
import remarkGfm from "remark-gfm"

import { answerOf, changeOf, inputs, NO_PICTURES, notRun, PICTURES, type PromptFile, UNASKED, wakingOf, whatRan } from "../../../plugin/src/conversation"
import { inLine, visible } from "../../../plugin/src/text"
import type { Item, Settled, Tool, Unasked } from "../conversation"
import { size, When } from "../parts"
import { FileIcon } from "./prompt-files"

/** Something in a conversation. */
export const ItemView = memo(function ItemView({ item }: { item: Item }) {
  switch (item.kind) {
    case "prompt":
      return <Prompt text={item.text} from={item.from} files={item.files} note={item.dropped} />
    case "text":
      return <Reply text={item.text} />
    case "thinking":
      return (
        <Expandable icon={<IconBulb size={16} />} label={item.writing ? "Thinking" : "Thought"} busy={item.writing}>
          <Output>{item.text}</Output>
        </Expandable>
      )
    case "tool":
      return <ToolView tool={item} />
    case "question":
      // The agent's own are part of its tools.
      if (!item.subagent || !item.settled) return null
      return <Answered settled={item.settled} about={item.input.command ?? item.name} />
    case "unasked":
      return item.tool ? null : <Ran it={item} />
    case "retry":
      return (
        <Alert
          color="yellow"
          title={item.pictures ? NO_PICTURES : "The AI service had a problem. Trying again."}
          style={{ overflowWrap: "anywhere" }}
        >
          {item.problem}
        </Alert>
      )
    case "ended":
      return item.problem ? (
        <Alert color="red" title="The agent couldn't continue" style={{ overflowWrap: "anywhere" }}>
          {item.problem}
        </Alert>
      ) : (
        <Text size="sm" c="dimmed">
          Stopped
        </Text>
      )
    case "without-asking":
      return (
        <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
          {changeOf(item)}
          {item.at && (
            <>
              {" "}
              <When at={item.at} />
            </>
          )}
        </Text>
      )
    case "woke":
      return (
        <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
          {wakingOf(item)}
        </Text>
      )
    case "model":
      return (
        <Text size="sm" c="dimmed" style={{ overflowWrap: "anywhere" }}>
          From here on with {inLine(item.model)} from “{inLine(item.connection)}”
        </Text>
      )
  }
})

/** What became of something the agent asked. */
function Answered({ settled, about }: { settled: Settled; about?: unknown }) {
  return (
    <Text size="sm" c="dimmed" px="sm" py={4} component="div" style={{ overflowWrap: "anywhere" }}>
      {answerOf(settled)}
      {settled.reason && (
        <>
          :{" "}
          <Text span inherit c="var(--mantine-color-text)">
            {settled.reason}
          </Text>
        </>
      )}
      {about !== undefined && (
        <Text span ff="monospace" fz="xs" lineClamp={2}>
          {visible(String(about))}
        </Text>
      )}
    </Text>
  )
}

/** What a subagent did without asking. */
function Ran({ it }: { it: Unasked }) {
  const all = whatRan(it)
  const { label } = TOOLS[it.name] ?? { label: it.name }
  const refused = it.settled?.answer === "refuse"
  return (
    <div>
      <Expandable
        icon={<IconRobot size={16} />}
        label={
          <>
            Subagent: {inLine(label)}{" "}
            <Text span inherit ff="monospace" fz="xs">
              {visible((all.find(([name]) => name === "command") ?? all[0])?.[1] ?? "")}
            </Text>
          </>
        }
        busy={false}
        badge={
          it.settled && (
            <Badge variant="light" color="gray">
              {refused ? "Refused" : "Interrupted"}
            </Badge>
          )
        }
      >
        <Inputs all={all} />
      </Expandable>
      <Note>{it.settled ? notRun(it.settled) : UNASKED}</Note>
    </div>
  )
}

const Note = ({ children }: { children: string }) => (
  <Text size="sm" c="dimmed" px="sm" py={4} style={{ overflowWrap: "anywhere" }}>
    {children}
  </Text>
)

export function Prompt(prompt: { text: string; from?: string | undefined; files: PromptFile[]; note: string | undefined }) {
  const { text, from, files, note } = prompt
  return (
    <Stack component="article" aria-label={from ? "Message from another agent" : "Your prompt"} align="flex-end" gap={4}>
      {from && (
        <Text size="xs" c="dimmed" style={{ overflowWrap: "anywhere" }}>
          From the agent for “{inLine(from)}”
        </Text>
      )}
      <Paper bg={from ? "var(--mantine-color-default-hover)" : "var(--mantine-primary-color-light)"} px="md" py="sm" maw="85%">
        <Text style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{from ? visible(text) : text}</Text>
        {files.length > 0 && (
          <Stack gap={6} mt="sm" role="list" aria-label="Files">
            {files.map(({ name, bytes, picture }, index) => (
              <Group key={index} role="listitem" gap={6} wrap="nowrap" align="flex-start">
                <Box pt={2} lh={0}>
                  <FileIcon isPicture={picture !== undefined} />
                </Box>
                <Text size="sm" style={{ overflowWrap: "anywhere" }}>
                  {inLine(name)}{" "}
                  <Text span size="xs" c="dimmed">
                    {[size(bytes), picture && PICTURES[picture]].filter(Boolean).join(" · ")}
                  </Text>
                </Text>
              </Group>
            ))}
          </Stack>
        )}
      </Paper>
      {note && (
        <Text size="xs" c="dimmed">
          {note}
        </Text>
      )}
    </Stack>
  )
}

/** The model wrote it, so it may only link elsewhere and never load anything. */
const PARTS: Components = {
  a: ({ href, children }) => (
    <Anchor href={href} target="_blank" rel="noreferrer">
      {children}
    </Anchor>
  ),
  img: ({ src, alt }) => (
    <Anchor href={typeof src === "string" ? src : undefined} target="_blank" rel="noreferrer">
      {alt || "Image"}
    </Anchor>
  ),
  // The page has its own headings.
  h1: "h3",
  h2: "h4",
  h3: "h5",
  h4: "h6",
  h5: "h6",
}

function Reply({ text }: { text: string }) {
  return (
    <Typography component="article" aria-label="Reply" style={{ overflowWrap: "anywhere" }}>
      <Markdown remarkPlugins={[remarkGfm]} components={PARTS}>
        {text}
      </Markdown>
    </Typography>
  )
}

/** Always says when there is more to scroll to, because someone may decide about it. */
export const Output = ({ children, error }: { children: string; error?: boolean }) => (
  <ScrollArea.Autosize mah={360} type="auto" viewportProps={{ tabIndex: 0, "aria-label": "Details" }}>
    <Box
      component="pre"
      ff="monospace"
      fz="xs"
      m={0}
      px="sm"
      py="xs"
      c={error ? "var(--mantine-color-red-text)" : undefined}
      style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
    >
      {visible(children)}
    </Box>
  </ScrollArea.Autosize>
)

/** Everything a tool was asked to do, each with its name. */
export const Inputs = ({ all }: { all: ReturnType<typeof inputs> }) =>
  all.map(([name, text]) => (
    <Box key={name}>
      <Text size="xs" c="dimmed" px="sm" pt="xs">
        {inLine(name)}
      </Text>
      <Output>{text}</Output>
    </Box>
  ))

/** One line that shows more when pressed. */
export function Expandable(props: { icon: ReactNode; label: ReactNode; busy: boolean; badge?: ReactNode; children?: ReactNode }) {
  const [open, { toggle }] = useDisclosure()
  return (
    <Paper withBorder>
      <UnstyledButton w="100%" px="sm" py={8} onClick={toggle} aria-expanded={open}>
        <Group gap="xs" wrap="nowrap">
          <IconChevronRight size={14} style={{ flexShrink: 0, transform: open ? "rotate(90deg)" : undefined }} />
          <Box c="dimmed" lh={0} style={{ flexShrink: 0 }}>
            {props.icon}
          </Box>
          <Text size="sm" truncate style={{ flex: 1 }} component="div">
            {props.label}
          </Text>
          {props.busy ? <Loader size="xs" aria-label="Running" /> : props.badge}
        </Group>
      </UnstyledButton>
      <Collapse expanded={open}>
        <Box style={{ borderTop: "1px solid var(--mantine-color-default-border)" }}>{props.children}</Box>
      </Collapse>
    </Paper>
  )
}

/** What each tool does, and which part of its input says the most. */
const TOOLS: Record<string, { label: string; icon: typeof IconTool; about: string }> = {
  edit: { label: "Edit", icon: IconFilePencil, about: "path" },
  glob: { label: "Find files", icon: IconSearch, about: "pattern" },
  grep: { label: "Search", icon: IconSearch, about: "pattern" },
  read: { label: "Read", icon: IconFileText, about: "path" },
  shell: { label: "Run", icon: IconTerminal2, about: "command" },
  subagent: { label: "Ask a subagent", icon: IconRobot, about: "description" },
  write: { label: "Write", icon: IconFilePencil, about: "path" },
}

function ToolView({ tool }: { tool: Tool }) {
  const { label, icon: Icon, about } = TOOLS[tool.name] ?? { label: tool.name, icon: IconTool, about: "" }
  const input: Record<string, unknown> = tool.input && typeof tool.input === "object" ? { ...tool.input } : {}
  const subject = input[about]
  // The line above may be cut off, so show long commands again.
  if (typeof subject === "string" && subject.length < 60 && !subject.includes("\n")) delete input[about]
  const failed = tool.result?.failed
  const settled = tool.asked === "waiting" ? undefined : tool.asked
  const badge = (label: string, color: string) => (
    <Badge variant="light" color={color}>
      {label}
    </Badge>
  )
  const row = (
    <Expandable
      icon={<Icon size={16} />}
      label={
        <>
          {label}{" "}
          {typeof subject === "string" && (
            <Text span inherit ff="monospace" fz="xs">
              {visible(subject)}
            </Text>
          )}
        </>
      }
      busy={!tool.result && !tool.left && tool.asked !== "waiting"}
      badge={
        tool.asked === "waiting"
          ? badge("Asks first", "yellow")
          : settled?.answer === "refuse"
            ? badge("Refused", "gray")
            : failed
              ? badge("Failed", "red")
              : tool.left && badge("Interrupted", "gray")
      }
    >
      <Inputs all={inputs(input)} />
      {tool.result && (
        <>
          <Text size="xs" c="dimmed" px="sm" pt="xs">
            {failed ? "Problem" : "Result"}
          </Text>
          <Output error={failed}>{tool.result.text || "Nothing"}</Output>
        </>
      )}
    </Expandable>
  )
  if (!settled && !tool.unasked) return row
  return (
    <div>
      {row}
      {settled ? <Answered settled={settled} /> : <Note>{UNASKED}</Note>}
    </div>
  )
}
