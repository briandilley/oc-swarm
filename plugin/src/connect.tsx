import type { InputRenderable } from "@opentui/core"
import type { Context } from "@opencode/plugin/tui/context"
import { usePlugin } from "@opencode/plugin/tui"
import { createSignal, onMount, Show } from "solid-js"

import { Keys, reasonOf, useClick, useTone } from "./parts.tsx"

/** Where people read what a swarm is and how to run one. */
const WEBSITE = "https://ocswarm.com"

type Asks<T> = {
  /** What the field has at first. */
  address: string
  /** Whether to say how to get into a swarm, for someone who may not be in one. */
  isNew: boolean
  /** What went wrong before this opened. */
  problem?: string | undefined
  /** Tries an address. If that fails, the dialog says why and stays open. */
  connect: (address: string) => Promise<T>
}

/**
 * Asks for the server's address until one works, and returns what `connect` made of it. Returns nothing if the person
 * closes the dialog. OpenCode's own prompt closes with each answer, so a mistake there looks as if nothing happened.
 */
export function askForServer<T>({ ui }: Context, left: AbortSignal, asks: Asks<T>): Promise<T | undefined> {
  return new Promise((resolve) => {
    const close = () => ui.dialog.clear()
    const done = (found?: T) => {
      left.removeEventListener("abort", close)
      resolve(found)
    }
    left.addEventListener("abort", close)
    const connected = (found: T) => {
      done(found)
      close()
    }
    ui.dialog.show(() => <Connect {...asks} connected={connected} />, () => done())
  })
}

function Connect<T>(props: Asks<T> & { connected: (found: T) => void }) {
  const context = usePlugin()
  const tone = useTone()
  const [connecting, setConnecting] = createSignal(false)
  const [problem, setProblem] = createSignal(props.problem)
  let input: InputRenderable | undefined
  const isOpen = () => input !== undefined && !input.isDestroyed
  const connect = async () => {
    const address = input?.value.trim()
    if (connecting()) return
    if (!address) return void setProblem("Enter an address first.")
    setConnecting(true)
    setProblem()
    try {
      const found = await props.connect(address)
      // They may have closed it meanwhile, and opened something else.
      if (isOpen()) props.connected(found)
    } catch (error) {
      setProblem(reasonOf(error))
    } finally {
      setConnecting(false)
    }
  }
  // Not at once, because Enter may still be on its way from the command that led here.
  onMount(() => void setTimeout(() => isOpen() && input!.focus(), 1))
  return (
    <box flexDirection="column" paddingX={4} paddingBottom={1} gap={1}>
      <box flexDirection="row" justifyContent="space-between">
        <text fg={context.theme.text.base}>
          <b>Connect to your swarm</b>
        </text>
        <box {...useClick(() => context.ui.dialog.clear())}>
          <text fg={context.theme.text.muted}>esc</text>
        </box>
      </box>
      <Show when={props.isNew}>
        <text fg={context.theme.text.base} wrapMode="word">
          This computer isn't connected to a swarm. To join one, ask whoever runs it for its address and an account. To start
          your own, see{" "}
          {WEBSITE}
        </text>
      </Show>
      <text fg={context.theme.text.muted}>Enter the address of the server.</text>
      <input
        ref={(it) => (input = it)}
        value={props.address}
        placeholder="https://swarm.example"
        placeholderColor={context.theme.text.muted}
        textColor={context.theme.text.base}
        focusedTextColor={context.theme.text.base}
        cursorColor={context.theme.text.base}
        onSubmit={() => void connect()}
      />
      <Show when={problem()}>
        {(problem) => (
          <text fg={tone("error")} wrapMode="word">
            {problem()}
          </text>
        )}
      </Show>
      <Show when={connecting()} fallback={
          <box flexDirection="row" {...useClick(() => void connect())}>
            <Keys keys={[["enter", "connect"]]} />
          </box>
        }>
        <text fg={context.theme.text.muted}>Connecting…</text>
      </Show>
    </box>
  )
}
