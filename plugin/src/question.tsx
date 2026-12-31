import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, For, type JSX, Match, onCleanup, Show, Switch } from "solid-js"

import { type Answer, answerOf, type Question, REFUSING, type Settled, wanted } from "./conversation.ts"
import { Composer, Keys, Readable, reasonOf, useClick, useQuiet, useTone } from "./parts.tsx"
import type { OpenSession } from "./server.ts"
import { inLine } from "./text.ts"

/** Something the agent only does once the person allows it. Shows exactly what that is. It
 * only opens when they ask for it, so nothing they type elsewhere can answer. */
export function QuestionView(props: {
  question: Question
  session: OpenSession | undefined
  send: (answer: Answer, reason: string) => Promise<void>
  /** Allows this by letting the agent work without asking, if the person still wants that after they read about it. */
  allowAll: () => Promise<void>
  /** Whether the connection was lost while answering, so nobody knows yet if that arrived. */
  unsure: boolean
  /** Back to the conversation. */
  back: () => void
}) {
  const context = usePlugin()
  const tone = useTone()
  const [refusing, setRefusing] = createSignal(false)
  const [sending, setSending] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  // What they write as a reason goes there.
  const { ready, wait: waitForQuiet } = useQuiet(/^[aser]$/, refusing)
  let left = false
  onCleanup(() => (left = true))
  // Nobody can allow something before all of it was on the screen.
  const [read, setRead] = createSignal(false)
  const seen = () => {
    if (read()) return
    setRead(true)
    setProblem()
  }
  let reason = ""

  const about = () => wanted(props.question)
  const answered = () => props.session?.answered.find(({ id }) => id === props.question.id)
  const over = () => props.session?.endedBecause || props.session?.stoppedBecause || props.session?.stopping
  const open = () => ready() && !props.question.settled && !props.question.unknown && !answered() && !over() && !props.unsure

  // Shared tools ask either way.
  const mayAllowAll = () => !props.question.shared && !props.session?.bot && props.session?.mayWorkWithoutAsking === true

  const send = (answer: Answer, reason: string) =>
    during(async () => {
      await props.send(answer, reason)
      // The person may look at another question by now.
      if (!left) props.back()
    })
  const during = async (run: () => Promise<void>) => {
    if (!open() || sending()) return
    setSending(true)
    setProblem()
    try {
      await run()
    } catch (error) {
      setProblem(reasonOf(error))
    } finally {
      setSending(false)
    }
  }
  const allow = (answer: "once" | "session" | "all") => {
    if (answer === "session" && !about().session) return
    if (answer === "all" && !mayAllowAll()) return
    if (!open() || sending()) return
    // The page closes by itself, because that answers this question too.
    if (read()) return void (answer === "all" ? during(props.allowAll) : send(answer, ""))
    setProblem("Read it to the end first, then you can allow it.")
  }
  const refuse = () => {
    if (open() && !sending()) setRefusing(true)
  }
  const stopRefusing = () => {
    setRefusing(false)
    waitForQuiet()
  }
  context.keymap.layer(() => ({
    enabled: () => open() && !refusing(),
    commands: [
      { bind: "a", title: "Allow once", run: () => allow("once") },
      { bind: "s", title: "Allow for this session", run: () => allow("session") },
      { bind: "e", title: "Allow this and everything after it", run: () => allow("all") },
      { bind: "r", title: "Refuse", run: refuse },
    ],
  }))
  context.keymap.layer(() => ({
    commands: [
      { bind: "escape", title: "Back", run: () => (refusing() && open() && !sending() ? stopRefusing() : props.back()) },
    ],
  }))

  const Choice = (choice: { bind: string; run: () => void; children: JSX.Element }) => {
    return (
      <box
        backgroundColor={context.theme.background.raised.high}
        paddingX={1}
        {...useClick(choice.run)}
      >
        <text fg={ready() && (read() || choice.bind === "r") ? context.theme.text.base : context.theme.text.faint} selectable={false}>
          <b>{choice.bind}</b> {choice.children}
        </text>
      </box>
    )
  }

  return (
    <Show
      when={!props.question.settled}
      fallback={
        <box flexDirection="column" flexGrow={1} gap={1}>
          <Show when={problem()}>{(problem) => <text fg={tone("warning")}>{problem()}</text>}</Show>
          <Answered settled={props.question.settled!} />
          <Keys keys={[["esc", "conversation"]]} />
        </box>
      }
    >
      <text fg={context.theme.text.base} flexShrink={0}>
        <b>{about().title}</b>
      </text>
      <Readable seen={seen}>
        <Show when={about().about}>
          <text fg={context.theme.text.base} flexShrink={0} marginBottom={1}>
            {about().about}
          </text>
        </Show>
        <box
          border={["left"]}
          borderColor={tone("warning")}
          backgroundColor={context.theme.background.raised.base}
          paddingX={1}
          flexDirection="column"
          flexShrink={0}
        >
          <Show when={about().command !== undefined}>
            <text fg={context.theme.text.base} wrapMode="char">
              {about().command}
            </text>
          </Show>
          <For each={about().inputs}>
            {([name, text]) => (
              <>
                <text fg={context.theme.text.muted}>{inLine(name)}</text>
                <text fg={context.theme.text.base} wrapMode="char">
                  {text}
                </text>
              </>
            )}
          </For>
        </box>
        <Show when={about().session}>
          <box flexDirection="column" flexShrink={0} marginTop={1}>
            <text fg={context.theme.text.muted}>{about().session}</text>
            <For each={props.question.similar}>
              {(pattern) => (
                <text fg={context.theme.text.base} paddingLeft={2} wrapMode="char">
                  {inLine(pattern)}
                </text>
              )}
            </For>
          </box>
        </Show>
      </Readable>
      {/* What went wrong before is no longer true once the agent stopped. */}
      <Show when={!over() && problem()}>
        {(problem) => <text fg={tone("error")} flexShrink={0}>{problem()}</text>}
      </Show>
      <Switch>
        {/* First, because it may have arrived before the agent stopped. */}
        <Match when={props.unsure}>
          <text fg={tone("warning")} flexShrink={0}>
            The connection was lost while your answer was sent. Finding out whether it arrived…
          </text>
        </Match>
        <Match when={over()}>
          <text fg={context.theme.text.muted} flexShrink={0}>Nobody can answer this any more.</text>
        </Match>
        <Match when={props.question.unknown}>
          <text fg={tone("warning")} flexShrink={0}>
            This version of the plugin doesn't know what this means, so you can't answer it here. Update the
            plugin, or answer in the server's web pages.
          </text>
        </Match>
        <Match when={answered() || sending()}>
          <text fg={context.theme.text.muted} flexShrink={0}>Sending your answer…</text>
        </Match>
        <Match when={refusing()}>
          <box flexDirection="column" flexShrink={0}>
            <text fg={context.theme.text.base}>Reason</text>
            <text fg={context.theme.text.muted}>{REFUSING[props.question.shared ? "shared" : "own"]}</text>
            <Composer
              placeholder="Why not?"
              sending="Sending your answer…"
              text={reason}
              keep={(text) => (reason = text)}
              send={(text) => send("refuse", text)}
            />
          </box>
        </Match>
        <Match when={true}>
          <box flexDirection="row" flexWrap="wrap" columnGap={1} flexShrink={0}>
            <Choice bind="a" run={() => allow("once")}>
              Allow once
            </Choice>
            <Show when={about().session}>
              <Choice bind="s" run={() => allow("session")}>
                Allow for this session
              </Choice>
            </Show>
            <Show when={mayAllowAll()}>
              <Choice bind="e" run={() => allow("all")}>
                Allow this and everything after it
              </Choice>
            </Show>
            <Choice bind="r" run={refuse}>
              Refuse
            </Choice>
          </box>
        </Match>
      </Switch>
      <Keys
        keys={
          refusing() && open() && !sending()
            ? [
                ["enter", "refuse"],
                ["esc", "back"],
              ]
            : [
                ["↑ ↓ pgup pgdn", "read all of it"],
                ["esc", "decide later"],
              ]
        }
      />
    </Show>
  )
}

/** What became of something the agent asked. */
function Answered(props: { settled: Settled }) {
  const context = usePlugin()
  return (
    <text fg={context.theme.text.muted} flexShrink={0}>
      {answerOf(props.settled)}
      {props.settled.reason && `: ${props.settled.reason}`}
    </text>
  )
}
