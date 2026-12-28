import { type MarkdownInlineHook, SyntaxStyle } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, type JSX, Match, onCleanup, Show, Switch } from "solid-js"

import { answerOf, type Item, NO_PICTURES, PICTURES, type PromptFile, type Settled, type Tool } from "./conversation.ts"
import { Notice, useTone } from "./parts.tsx"
import type { Tone } from "./state.ts"
import { inLine, size, visible } from "./text.ts"

const FEW_LINES = 8
/** Drawing more would slow OpenCode down. */
const MANY_LINES = 400
const LONGEST_LINE = 1_000

/** Something in a conversation. */
export function ItemView(props: { item: Item; style: SyntaxStyle }) {
  const context = usePlugin()
  const is = <Kind extends Item["kind"]>(kind: Kind) =>
    props.item.kind === kind ? (props.item as Item & { kind: Kind }) : undefined
  return (
    <Switch>
      <Match when={is("prompt")}>
        {(item) => (
          <Prompt text={item().text} from={item().from} files={item().files} note={item().dropped} />
        )}
      </Match>
      <Match when={is("text")}>
        {(item) => (
          <markdown
            content={item().text}
            streaming={item().writing}
            syntaxStyle={props.style}
            fg={context.theme.text.base}
            inlineHook={onlyWebLinks}
            flexShrink={0}
          />
        )}
      </Match>
      <Match when={is("thinking")}>
        {(item) => (
          <Foldable text={item().text} few={0}>
            <text fg={context.theme.text.muted}>{item().writing ? "Thinking…" : "Thought"}</text>
          </Foldable>
        )}
      </Match>
      <Match when={is("tool")}>{(item) => <ToolView tool={item()} />}</Match>
      {/* The agent's own are part of its tools. */}
      <Match when={is("question")}>
        {(item) => (
          <Show when={item().subagent && item().settled}>
            {(settled) => <Answered settled={settled()} about={String(item().input.command ?? item().name)} />}
          </Show>
        )}
      </Match>
      <Match when={is("retry")}>
        {(item) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>
              {item().pictures ? NO_PICTURES : "The AI service had a problem. Trying again."}
            </text>
            <text fg={context.theme.text.muted}>{item().problem}</text>
          </Notice>
        )}
      </Match>
      <Match when={is("ended")}>
        {(item) => (
          <Show when={item().problem} fallback={<text fg={context.theme.text.muted}>Stopped</text>}>
            {(problem) => (
              <Notice tone="error">
                <text fg={context.theme.text.base}>The agent couldn't continue</text>
                <text fg={context.theme.text.muted}>{problem()}</text>
              </Notice>
            )}
          </Show>
        )}
      </Match>
    </Switch>
  )
}

/** What became of something the agent asked. */
export function Answered(props: { settled: Settled; about?: string }) {
  const context = usePlugin()
  return (
    <box flexDirection="column" flexShrink={0}>
      <text fg={context.theme.text.muted}>
        {answerOf(props.settled)}
        {props.settled.reason && `: ${props.settled.reason}`}
      </text>
      <Show when={props.about}>
        {(about) => (
          <text fg={context.theme.text.muted} paddingLeft={2} maxHeight={2}>
            {short(about())}
          </text>
        )}
      </Show>
    </box>
  )
}

/** What the person asked for, or with `from`, what another agent of the same plan wrote. */
export function Prompt(props: {
  text: string
  from?: string | undefined
  files?: PromptFile[] | undefined
  note?: string | undefined
}) {
  const context = usePlugin()
  return (
    <box
      border={["left"]}
      borderColor={props.from ? context.theme.text.muted : context.theme.text.feedback.info.base}
      backgroundColor={context.theme.background.raised.base}
      paddingX={1}
      flexDirection="column"
      flexShrink={0}
    >
      <Show when={props.from}>
        {(from) => <text fg={context.theme.text.muted}>From the agent for “{inLine(from())}”, not from you</text>}
      </Show>
      <text fg={context.theme.text.base}>{props.from ? visible(props.text) : props.text}</text>
      <For each={props.files}>
        {({ name, bytes, picture }) => (
          <text fg={context.theme.text.muted}>
            <span style={{ fg: context.theme.text.base }}>{inLine(name)}</span>{" "}
            {[size(bytes), picture && PICTURES[picture]].filter(Boolean).join(" · ")}
          </text>
        )}
      </For>
      <Show when={props.note}>
        <text fg={context.theme.text.muted}>{props.note}</text>
      </Show>
    </box>
  )
}

/** What each tool does, and which part of its input says the most. */
const TOOLS: Record<string, { label: string; about: string }> = {
  edit: { label: "Edit", about: "path" },
  glob: { label: "Find files", about: "pattern" },
  grep: { label: "Search", about: "pattern" },
  read: { label: "Read", about: "path" },
  shell: { label: "Run", about: "command" },
  subagent: { label: "Ask a subagent", about: "description" },
  write: { label: "Write", about: "path" },
}

// Not a plain lookup, because the agent chooses the name.
const known = ({ name }: Tool) => (Object.hasOwn(TOOLS, name) ? TOOLS[name] : undefined)

/** The part of a tool's input that says the most. */
function subjectOf(tool: Tool) {
  const about = known(tool)?.about
  const value = about && tool.input && typeof tool.input === "object" ? (tool.input as Record<string, unknown>)[about] : undefined
  return typeof value === "string" ? value : ""
}

/** What an agent does with a tool, such as "Run npm test". */
export const aboutTool = (tool: Tool) => `${known(tool)?.label ?? tool.name} ${subjectOf(tool).split("\n")[0]}`.trim()

function ToolView(props: { tool: Tool }) {
  const context = usePlugin()
  const tone = useTone()
  const state = (): { label: string; tone: Tone } | undefined => {
    const { asked, result, left } = props.tool
    if (asked === "waiting") return { label: "Asks first", tone: "warning" }
    if (asked?.answer === "refuse") return { label: "Refused", tone: "muted" }
    if (result?.failed) return { label: "Failed", tone: "error" }
    if (left) return { label: "Interrupted", tone: "muted" }
    if (!result) return { label: "Running…", tone: "info" }
  }
  const settled = () => (props.tool.asked === "waiting" ? undefined : props.tool.asked)
  return (
    <Foldable text={props.tool.result?.text ?? ""} few={FEW_LINES}>
      <text fg={context.theme.text.base}>
        <b>{known(props.tool)?.label ?? props.tool.name}</b> {short(subjectOf(props.tool))}
        <Show when={state()}>{(state) => <span style={{ fg: tone(state().tone) }}> {state().label}</span>}</Show>
      </text>
      <Show when={settled()}>{(settled) => <Answered settled={settled()} />}</Show>
    </Foldable>
  )
}

/** Shows the first lines of a text, and more after a click. */
function Foldable(props: { text: string; few: number; children: JSX.Element }) {
  const context = usePlugin()
  const [open, setOpen] = createSignal(false)
  const lines = () => props.text.trimEnd().split("\n")
  const shown = () => (props.text.trim() ? lines().slice(0, open() ? MANY_LINES : props.few) : [])
  const more = () => (props.text.trim() ? lines().length - shown().length : 0)
  return (
    <box flexDirection="column" flexShrink={0} onMouseUp={() => setOpen(!open())}>
      {props.children}
      <Show when={shown().length}>
        <text fg={context.theme.text.muted} paddingLeft={2}>
          {shown().map((line) => short(line)).join("\n")}
        </text>
      </Show>
      <Show when={more() > 0}>
        <text fg={context.theme.text.faint} paddingLeft={2}>
          {open() ? `${more()} more lines are in the server's web pages` : `${more()} more ${more() === 1 ? "line" : "lines"}, click to show`}
        </text>
      </Show>
    </box>
  )
}

const short = (text: string) => (text.length > LONGEST_LINE ? `${text.slice(0, LONGEST_LINE)}…` : text)

/** The model wrote them, so a click may open a web page and nothing else. */
const onlyWebLinks: MarkdownInlineHook = (spans) =>
  spans.map((span) => (span.link && !/^https?:\/\//i.test(span.link.url) ? { ...span, link: undefined } : span))

/** Colors for replies, in the person's own theme. */
export function useReplyStyle() {
  const { renderer, theme } = usePlugin()
  const { markdown, syntax } = theme
  const style = SyntaxStyle.fromStyles(
    {
      default: { fg: theme.text.base },
      comment: { fg: syntax.comment, italic: true },
      string: { fg: syntax.string },
      number: { fg: syntax.number },
      keyword: { fg: syntax.keyword },
      function: { fg: syntax.function },
      type: { fg: syntax.type },
      variable: { fg: syntax.variable },
      operator: { fg: syntax.operator },
      punctuation: { fg: syntax.punctuation },
      "markup.heading": { fg: markdown.heading, bold: true },
      "markup.strong": { fg: markdown.strong, bold: true },
      "markup.italic": { fg: markdown.emphasis, italic: true },
      "markup.list": { fg: markdown.listItem },
      "markup.quote": { fg: markdown.blockQuote, italic: true },
      "markup.raw": { fg: markdown.code },
      "markup.link": { fg: markdown.link, underline: true },
      "markup.link.label": { fg: markdown.linkText, underline: true },
      "markup.link.url": { fg: markdown.link, underline: true },
    },
    renderer.nativeScene,
  )
  // Not before the last frame that uses it.
  onCleanup(() => void renderer.idle().then(() => style.destroy()))
  return style
}
