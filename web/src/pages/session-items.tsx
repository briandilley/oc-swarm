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

import type { Item, Tool } from "../conversation"

/** Something in a conversation. */
export const ItemView = memo(function ItemView({ item }: { item: Item }) {
  switch (item.kind) {
    case "prompt":
      return <Prompt text={item.text} />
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
    case "retry":
      return (
        <Alert color="yellow" title="The AI service had a problem. Trying again.">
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
  }
})

export function Prompt({ text, waiting }: { text: string; waiting?: boolean }) {
  return (
    <Stack component="article" aria-label="Your prompt" align="flex-end" gap={4}>
      <Paper bg="var(--mantine-primary-color-light)" px="md" py="sm" maw="85%">
        <Text style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{text}</Text>
      </Paper>
      {waiting && (
        <Text size="xs" c="dimmed">
          Not delivered yet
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

const Output = ({ children, error }: { children: string; error?: boolean }) => (
  <ScrollArea.Autosize mah={360} viewportProps={{ tabIndex: 0, "aria-label": "Details" }}>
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
      {children}
    </Box>
  </ScrollArea.Autosize>
)

/** One line that shows more when pressed. */
function Expandable(props: { icon: ReactNode; label: ReactNode; busy: boolean; badge?: ReactNode; children?: ReactNode }) {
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
  subagent: { label: "Ask another agent", icon: IconRobot, about: "description" },
  write: { label: "Write", icon: IconFilePencil, about: "path" },
}

function ToolView({ tool }: { tool: Tool }) {
  const { label, icon: Icon, about } = TOOLS[tool.name] ?? { label: tool.name, icon: IconTool, about: "" }
  const input: Record<string, unknown> = tool.input && typeof tool.input === "object" ? { ...tool.input } : {}
  const subject = input[about]
  // The line above may be cut off, so show long commands again.
  if (typeof subject === "string" && subject.length < 60 && !subject.includes("\n")) delete input[about]
  const failed = tool.result?.failed
  return (
    <Expandable
      icon={<Icon size={16} />}
      label={
        <>
          {label}{" "}
          {typeof subject === "string" && (
            <Text span inherit ff="monospace" fz="xs">
              {subject}
            </Text>
          )}
        </>
      }
      busy={!tool.result && !tool.left}
      badge={
        (failed || tool.left) && (
          <Badge variant="light" color={failed ? "red" : "gray"}>
            {failed ? "Failed" : "Interrupted"}
          </Badge>
        )
      }
    >
      {Object.entries(input).map(([name, value]) => (
        <Box key={name}>
          <Text size="xs" c="dimmed" px="sm" pt="xs">
            {name}
          </Text>
          <Output>{typeof value === "string" ? value : JSON.stringify(value, null, 2)}</Output>
        </Box>
      ))}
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
}
