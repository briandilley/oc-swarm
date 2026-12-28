import type { ScrollBoxRenderable } from "@opentui/core"
import { usePlugin } from "@opencode/plugin/tui"
import { createEffect, createSignal, For, on, onCleanup, Show, untrack } from "solid-js"
import { createStore, reconcile } from "solid-js/store"

import { ANSWERS, type Conversation, EMPTY, follow, inLineAt, isTold, missed, newest, type Question, wanted, wordsOf } from "./conversation.ts"
import { ItemView, Prompt, useReplyStyle } from "./items.tsx"
import { Composer, Keys, Lost, Notice, reasonOf, useCurrent, useTone } from "./parts.tsx"
import { QuestionView } from "./question.tsx"
import { clone, entries, modelNameOf, Problem, session as load, stop } from "./server.ts"
import { stateOf } from "./state.ts"
import { choiceIn, type Draft, placeOf, type Swarm } from "./swarm.ts"
import { inLine, titleOf } from "./text.ts"
import { inWords, tokensOf } from "./used.ts"

/** Long sessions would slow OpenCode down, and local work with it. */
const MOST_SHOWN = 300
/** Of something the agent asks, next to the conversation. All of it shows before answering. */
const FEW_LINES = 5
const FEW_LETTERS = 400

/** Where the person types the first prompt of a session. */
export function NewSessionPage(props: { swarm: Swarm }) {
  const { swarm } = props
  const context = usePlugin()
  context.keymap.layer(() => ({
    commands: [
      { bind: "escape", title: "Back to local work", run: swarm.leave },
      {
        bind: "ctrl+r",
        title: "Start with another repository",
        enabled: swarm.draft() !== undefined,
        run: () => void swarm.changeRepository(),
      },
    ],
  }))
  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <text fg={context.theme.text.base} flexShrink={0}>
        <b>New remote session</b>
      </text>
      <Show when={swarm.draft()} fallback={<text fg={context.theme.text.muted}>Run /swarm-new to start one.</text>}>
        {(draft) => (
          <>
            <box flexGrow={1} flexDirection="column">
              <text fg={context.theme.text.muted}>
                Machine <span style={{ fg: context.theme.text.base }}>{draft().machine.name}</span>
              </text>
              <text fg={context.theme.text.muted}>
                AI connection <span style={{ fg: context.theme.text.base }}>{draft().connection.name}</span>
              </text>
              <text fg={context.theme.text.muted}>
                Model <span style={{ fg: context.theme.text.base }}>{draft().modelName}</span>
              </text>
              <StartsWith draft={draft()} />
              <text fg={context.theme.text.muted} marginTop={1}>
                Your sessions on this machine share one sandbox. Each has its own folder, but its code can reach
                the files of the others and everything you signed in to there. For code you don't trust, start a
                session with a new sandbox on {swarm.server}/sessions/new.
              </text>
            </box>
            <Composer
              placeholder="What should the agent do?"
              sending="Starting…"
              text={swarm.unsent.get("") ?? ""}
              keep={(text) => swarm.unsent.set("", text)}
              files={swarm.files.of("")}
              send={(text) => swarm.begin(draft(), text)}
              unsure={swarm.unsure().has("")}
              ready={swarm.typesHere}
            />
          </>
        )}
      </Show>
      <Keys
        keys={[
          ["enter", "start"],
          ["shift+enter", "new line"],
          ["ctrl+l", "add file"],
          ["ctrl+v", "add copied picture"],
          ["ctrl+r", "repository"],
          ["esc", "local work"],
        ]}
      />
    </box>
  )
}

/** Which files the agent finds, and what it would miss. */
function StartsWith(props: { draft: Draft }) {
  const context = usePlugin()
  const repository = () => props.draft.repository
  /** Only known for the repository here. */
  const missing = () => {
    const { local } = props.draft
    return local?.repository && local.repository.address === repository()?.address ? local.missing : undefined
  }
  return (
    <Show
      when={repository()}
      fallback={
        <box flexDirection="column" marginTop={1} gap={1}>
          <text fg={context.theme.text.muted}>
            The agent starts with an empty folder on that machine. Of your local files, it only gets what you
            add to a prompt.
          </text>
          <Show when={props.draft.local?.problem}>
            {(problem) => <text fg={context.theme.text.muted}>{problem()}</text>}
          </Show>
        </box>
      }
    >
      {(repository) => (
        <box flexDirection="column" gap={1}>
          <box flexDirection="column">
            <text fg={context.theme.text.muted} wrapMode="char">
              Repository <span style={{ fg: context.theme.text.base }}>{repository().address}</span>
            </text>
            <text fg={context.theme.text.muted} wrapMode="char">
              Branch <span style={{ fg: context.theme.text.base }}>{repository().branch || "The repository's usual one"}</span>
            </text>
          </box>
          <text fg={context.theme.text.muted}>
            The agent starts with a new clone of it on that machine. Of your local files, it only gets what
            you add to a prompt. The repository has to be public.
          </text>
          <Show when={missing()}>
            {(missing) => (
              <Show
                when={missing().length}
                fallback={
                  <text fg={context.theme.text.muted}>
                    Everything here is committed and pushed, going by what this computer last knew about it.
                  </text>
                }
              >
                <Notice tone="warning">
                  <text fg={context.theme.text.base}>The agent won't get this from your computer:</text>
                  <For each={missing()}>{(one) => <text fg={context.theme.text.base}>- {one}</text>}</For>
                  <text fg={context.theme.text.muted}>
                    This goes by what your computer last knew about the repository. Commit and push what the agent needs.
                  </text>
                </Notice>
              </Show>
            )}
          </Show>
        </box>
      )}
    </Show>
  )
}

/** A conversation with a remote agent. Can start with something that it asks. */
export function SessionPage(props: { swarm: Swarm; id: string; question: string; time: string | undefined }) {
  const { swarm, id } = props
  const context = usePlugin()
  const tone = useTone()
  const style = useReplyStyle()
  const { current, refresh } = useCurrent(swarm.link, () => swarm.ask((access) => load(access, id)), 2)
  const [talk, setTalk] = createStore<Conversation & { cut?: boolean }>({ ...EMPTY, items: [] })
  /** The question to answer. Its view stays when someone else does, so that no key ends up in
   * the conversation. */
  const [answering, setAnswering] = createSignal("")
  let view: ScrollBoxRenderable | undefined

  const left = new AbortController()
  onCleanup(() => left.abort())
  let whole = EMPTY
  let cut = false
  void follow(
    (after, signal) => swarm.ask((access) => entries(access, id, after, signal)),
    swarm.link,
    left.signal,
    (change) => {
      if (left.signal.aborted) return
      whole = change(whole)
      const recent = newest(whole, MOST_SHOWN, untrack(answering))
      cut ||= recent.items.length < whole.items.length
      whole = recent
      setTalk(reconcile({ ...whole, cut }))
    },
  )

  const waiting = () => (current.value?.waiting ?? []).filter(({ id }) => !talk.items.some((item) => item.id === id))
  const questions = () => talk.items.filter((item): item is Question => item.kind === "question" && !item.settled)
  // What the server knows about the session changed along with this.
  createEffect(on([() => talk.working, () => questions().length, () => talk.ready], () => void refresh(), { defer: true }))
  // Answered elsewhere, so the notice about them goes too.
  createEffect(
    on([() => talk.ready, () => questions().length], ([ready]) => {
      const open = new Set(questions().map((question) => question.id))
      if (ready) swarm.settled(id, (question) => !open.has(question))
    }),
  )
  // Subagents may work longer than the agent itself.
  const problem = () => {
    const problem = current.value?.problem
    return problem && !isTold(problem, talk.items) ? problem : undefined
  }
  const stopped = () => current.value?.endedBecause ?? current.value?.stoppedBecause
  const busy = () => (talk.working || current.value?.state === "working") && !stopped()
  // What it says is older than a turn that just began.
  const background = () => (!talk.working && current.value?.background) || undefined
  const disconnected = () =>
    Boolean(current.value && !current.value.endedBecause && (!current.value.aiConnectionId || current.value.modelGone))
  // Someone whose plan can't be used right now may also wait until it can.
  const needsConnection = () => disconnected() || Boolean(current.value?.needsConnection)
  const choosing = () => swarm.unsure().has(choiceIn(id))
  const notCloned = () => current.value?.state === "notCloned" && !current.value.endedBecause
  /** Without an AI connection, the person chooses another one first. */
  const canClone = () => notCloned() && !needsConnection()
  const hasFiles = () => !["cloning", "notCloned"].includes(current.value?.state ?? "")
  const canStop = () =>
    !current.value?.endedBecause && !notCloned() && (busy() || Boolean(background()) || waiting().length > 0 || questions().length > 0 || current.value?.stopping)
  const end = async () => {
    try {
      await swarm.ask((access) => stop(access, id))
    } catch (error) {
      // It may have arrived. Stopping again does no harm.
      const unsure = error instanceof Problem && error.passes
      const title = unsure ? "The agent may not have stopped" : "The agent wasn't stopped"
      context.ui.toast.show({ title, message: reasonOf(error), variant: "error" })
    }
    await refresh()
  }

  const cloneAgain = async () => {
    try {
      await swarm.ask((access) => clone(access, id))
    } catch (error) {
      context.ui.toast.show({ title: "The repository wasn't cloned", message: reasonOf(error), variant: "error" })
    }
    await refresh()
  }

  createEffect(on([() => props.question, () => props.time], ([question]) => setAnswering(question)))
  const isAnswered = ({ id }: Question) => current.value?.answered.some((one) => one.id === id) ?? false
  const answerFirst = () => {
    const question = questions().find((one) => !isAnswered(one)) ?? questions()[0]
    if (question) setAnswering(question.id)
  }
  /** Another one that waits here, after the one on the screen. */
  const next = () => {
    const all = questions()
    const at = all.findIndex(({ id }) => id === answering())
    const other = [...all.slice(at + 1), ...all.slice(0, Math.max(at, 0))].find((one) => !isAnswered(one))
    return other && (() => void setAnswering(other.id))
  }
  const asked = () => talk.items.find((item): item is Question => item.kind === "question" && item.id === answering())
  createEffect(() => swarm.setShown(id))
  onCleanup(() => swarm.setShown(""))

  context.keymap.layer(() => ({
    enabled: () => !answering(),
    // Before the command that looks for questions in every session.
    priority: 1,
    commands: [
      { bind: "ctrl+y", title: "Answer the agent", enabled: questions().length > 0, run: answerFirst },
      { bind: "ctrl+s", title: "Stop the agent", enabled: canStop() ?? false, run: () => void end() },
      {
        bind: "ctrl+o",
        title: "Choose another AI connection",
        enabled: needsConnection() && !choosing(),
        run: () => void swarm.reconnect(id).then(refresh),
      },
      { bind: "ctrl+r", title: "Clone the repository again", enabled: canClone(), run: () => void cloneAgain() },
      { bind: "ctrl+g", title: "Show changes", enabled: hasFiles(), run: () => swarm.openChanges(id) },
      { bind: "escape", title: "Back to local work", run: swarm.leave },
      { bind: "tab", title: "Remote sessions", run: () => void swarm.openPages() },
      { bind: "pageup", title: "Scroll up", run: () => view?.scrollBy(-0.5, "viewport") },
      { bind: "pagedown", title: "Scroll down", run: () => view?.scrollBy(0.5, "viewport") },
    ],
  }))

  context.keymap.layer(() => ({
    enabled: () => Boolean(answering()) && !asked(),
    commands: [{ bind: "escape", title: "Back", run: () => void setAnswering("") }],
  }))
  const unanswered = (question: Question) => {
    if (current.value?.stopping || stopped()) return "Nobody can answer this any more."
    if (isAnswered(question)) return "Sending your answer…"
    if (question.unknown) return "This version of the plugin can't show it. Press ctrl+y to see what to do."
    return "Press ctrl+y to see all of it and answer."
  }
  const answers = () => (
    <Show
      when={asked()?.id}
      keyed
      fallback={
        <box flexDirection="column" gap={1}>
          <text fg={context.theme.text.muted}>{talk.ready ? ANSWERS.none : "Loading"}</text>
          <Keys keys={[["esc", "conversation"]]} />
        </box>
      }
    >
      {(question: string) => (
        <QuestionView
          question={asked()!}
          session={current.value}
          send={async (answer, reason) => {
            await swarm.answer(id, asked()!, answer, reason)
            await refresh()
          }}
          unsure={swarm.unsure().has(`${id}/${question}`)}
          next={next()}
          back={() => setAnswering("")}
        />
      )}
    </Show>
  )

  return (
    <box flexDirection="column" flexGrow={1} paddingX={2} paddingY={1} gap={1}>
      <box flexDirection="column" flexShrink={0}>
        <text fg={context.theme.text.base} wrapMode="none" truncate height={1}>
          <b>{current.value ? titleOf(current.value) : "Remote session"}</b>
        </text>
        <Show when={current.value} fallback={<text fg={context.theme.text.muted}>Loading</text>}>
          {(session) => (
            <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
              <span style={{ fg: tone(stateOf(session()).tone) }}>● {stateOf(session()).label}</span> · Remote on{" "}
              {session().machineName} · {modelNameOf(session())}
              {session().next ? `, then ${modelNameOf(session().next!)}` : ""}
              {session().repository ? ` · ${placeOf({ address: session().repository!, branch: session().branch ?? "" })}` : ""}
            </text>
          )}
        </Show>
        <Show when={current.value?.used && tokensOf(current.value.used) > 0 && current.value.used}>
          {(used) => (
            <text fg={context.theme.text.muted} wrapMode="none" truncate height={1}>
              Used so far: {inWords(used())}
            </text>
          )}
        </Show>
      </box>
      <Show when={current.problem} fallback={<Lost swarm={swarm} stopped={Boolean(stopped())} />}>
        {(problem) => (
          <Notice tone="warning">
            <text fg={context.theme.text.base}>{problem()}</text>
          </Notice>
        )}
      </Show>
      <Show when={!answering()} fallback={answers()}>
        <scrollbox
          ref={(it) => (view = it)}
          flexGrow={1}
          focusable={false}
          stickyScroll
          stickyStart="bottom"
          contentOptions={{ flexDirection: "column", gap: 1 }}
        >
          <Show when={talk.cut}>
            <text fg={context.theme.text.muted}>Earlier parts are in the server's web pages.</text>
          </Show>
          <For each={talk.items}>{(item) => <ItemView item={item} style={style} />}</For>
          <For each={waiting()}>{(one) => <Prompt {...wordsOf(one)} files={one.files} note="Not delivered yet" />}</For>
          <For each={questions()}>
            {(question) => (
              <Notice tone="warning">
                <text fg={context.theme.text.base}>{wanted(question).title}</text>
                <text fg={context.theme.text.base} wrapMode="char">
                  {beginning(wanted(question).command ?? wanted(question).inputs.map((input) => input.join(": ")).join("\n"))}
                </text>
                <text fg={context.theme.text.muted}>{unanswered(question)}</text>
              </Notice>
            )}
          </For>
          <Show when={talk.ready && current.value && missed(current.value)}>
            {(missed) => (
              <Notice tone="warning">
                <Show when={missed().title}>
                  <text fg={context.theme.text.base}>
                    <b>{missed().title}</b>
                  </text>
                </Show>
                <text fg={context.theme.text.base}>{missed().text}</text>
              </Notice>
            )}
          </Show>
          <Show
            when={!current.value?.offline && problem()}
            fallback={
              <Show when={(busy() || (waiting().length > 0 && !stopped())) && questions().length === 0 && !current.value?.offline}>
                <text fg={context.theme.text.muted}>
                  {busy()
                    ? talk.place
                      ? inLineAt(talk.place, talk.limited)
                      : (background() ?? "Working…")
                    : current.value?.state === "cloning"
                      ? "Cloning the repository…"
                      : "Getting the agent and its sandbox ready…"}
                </text>
              </Show>
            }
          >
            {(problem) => (
              <Notice tone={notCloned() ? "error" : "warning"}>
                <Show when={notCloned()}>
                  <text fg={context.theme.text.base}>
                    <b>The agent hasn't started</b>
                  </text>
                </Show>
                <text fg={context.theme.text.base}>{problem()}</text>
                <Show when={current.value?.waits?.for === "share"}>
                  <text fg={context.theme.text.muted}>
                    You see your sandboxes at {swarm.server}/machines/{current.value?.machineId}
                  </text>
                </Show>
                <Show when={notCloned()}>
                  <text fg={context.theme.text.muted}>
                    {canClone() ? "Press ctrl+r to try again, or run" : "Run"} /swarm-new to start over.
                  </text>
                </Show>
              </Notice>
            )}
          </Show>
          <Show when={current.value?.state === "idle" && [current.value.endedPrograms, background()].filter(Boolean).join(" ")}>
            {(note) => <text fg={context.theme.text.muted}>{note()}</text>}
          </Show>
        </scrollbox>
        <Show when={stopped() ?? current.value?.stoppedNote}>
          {(why) => (
            <Notice tone="muted">
              <text fg={context.theme.text.base}>{why()}</text>
            </Notice>
          )}
        </Show>
        <Show when={choosing()}>
          <text fg={tone("warning")} flexShrink={0}>
            The connection was lost while you chose another AI connection. Finding out whether that arrived…
          </text>
        </Show>
        <Show
          when={!current.value?.endedBecause && !disconnected()}
          fallback={<Unsent swarm={swarm} id={id} back={disconnected()} />}
        >
          <Composer
            placeholder={busy() && !background() ? "Correct the agent while it works" : "Ask for something else"}
            sending="Sending…"
            text={swarm.unsent.get(id) ?? ""}
            keep={(text) => swarm.unsent.set(id, text)}
            files={swarm.files.of(id)}
            send={async (text) => {
              await swarm.prompt(id, text)
              await refresh()
            }}
            before={swarm.onItsWay(id)}
            unsure={swarm.unsure().has(id)}
            ready={swarm.typesHere}
          />
        </Show>
        <Keys
          keys={[
            ...(questions().length ? [["ctrl+y", "answer"] as [string, string]] : []),
            ...(choosing() || disconnected() ? [] : [["enter", "send"], ["ctrl+l", "add file"], ["ctrl+v", "add copied picture"]] as [string, string][]),
            ...(needsConnection() && !choosing() ? [["ctrl+o", "choose AI connection"] as [string, string]] : []),
            ...(canStop() ? [["ctrl+s", "stop"] as [string, string]] : []),
            ...(canClone() ? [["ctrl+r", "try again"] as [string, string]] : []),
            ...(hasFiles() ? [["ctrl+g", "changes"] as [string, string]] : []),
            ["tab", "remote sessions"],
            ["esc", "local work"],
          ]}
        />
      </Show>
    </box>
  )
}

/** What became of a prompt while nobody can send one, because its session ended or lost its AI
 * connection meanwhile. */
function Unsent(props: { swarm: Swarm; id: string; /** Whether they can send it later. */ back: boolean }) {
  const context = usePlugin()
  const tone = useTone()
  // Looks again once a prompt isn't on its way any more.
  const text = () => (props.swarm.onItsWay(props.id) ? "" : (props.swarm.unsent.get(props.id) ?? "").trim())
  return (
    <Show
      when={!props.swarm.unsure().has(props.id)}
      fallback={
        <text fg={tone("warning")} flexShrink={0}>
          The connection was lost while your prompt was sent. Finding out whether it arrived…
        </text>
      }
    >
      <Show when={text()}>
        <Notice tone="warning">
          <text fg={context.theme.text.base}>
            This wasn't sent.{props.back ? " You can send it once you chose another AI connection." : ""}
          </text>
          <text fg={context.theme.text.muted} wrapMode="char">{beginning(text())}</text>
          <For each={props.swarm.files.all(props.id)}>
            {({ name }) => <text fg={context.theme.text.muted} wrapMode="char">+ {inLine(name)}</text>}
          </For>
        </Notice>
      </Show>
    </Show>
  )
}

/** Enough of a text to know what it is about. */
function beginning(text: string) {
  const lines = text.split("\n").slice(0, FEW_LINES).join("\n").slice(0, FEW_LETTERS)
  return lines.length < text.length ? `${lines}…` : text
}
