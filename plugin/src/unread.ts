// Keeps keys away from a question that people can't have read yet. OpenCode's terminal shows a new one as soon as it
// knows it, in the place of the prompt, or of the one before. An Enter for that one, or for a prompt, would then allow
// something that nobody has looked at. And what people type would be lost.
//
// So while they type, a new question of a remote agent stays off the screen. If they go on with their prompt when one
// has just come, it leaves again, and the prompt gets those keys. OpenCode has nothing for plugins to hold back a question,
// so this changes what its terminal finds in its own list. If a later version doesn't look there, the question is on the
// screen at once, and still gets no key before it could be read.

import type { usePlugin } from "@opencode/plugin/tui"
import type { KeyEvent, PasteEvent } from "@opentui/core"
import { createSignal } from "solid-js"

type Context = Pick<ReturnType<typeof usePlugin>, "data" | "keymap" | "renderer" | "ui">
type Forms = Context["data"]["session"]["form"]["list"]
type One = NonNullable<ReturnType<Forms>>[number]

/** How long a question has to be on the screen without any key before it gets one, in milliseconds. */
const LONG_ENOUGH = 1_000
/** How long people have to leave the keyboard alone before a new one comes, in milliseconds. */
const QUIET = 1_000
/** How often to look which one is there. A key also looks. */
const OFTEN = 100
/** What OpenCode calls it while a question gets the keys. */
const ASKING = "form"
/** How long the prompt may take to come back, in milliseconds. */
const PATIENCE = 1_000
const LETTERS = /^[^\p{C}\p{Zl}\p{Zp}]+$/u
/** What chooses an answer in a question, but could also be how a prompt begins. */
const CHOOSES = /^[\dhjkl ]$/
/** Without Ctrl and the like, these are more likely for a question than for a prompt that someone has begun. */
const ANSWERS = new Set(["return", "enter", "kpenter", "escape", "up", "down", "tab"])
/** Closes a question in OpenCode, which refuses it. People can choose other keys. */
const CLOSES = ["ctrl+c", "ctrl+d"]
type Whole = { whole?: { question: string }; asks?: { question: string } }

/**
 * Does this for one of our sessions, while it's the one on the screen, until `left`. `typed` says when the person last used the keyboard. Returns
 * all questions of a session, also those that aren't on the screen yet.
 */
export function keepUnread(
  { data, keymap, renderer }: Context,
  session: () => string | undefined,
  typed: () => number,
  left: AbortSignal,
): Forms {
  /** Without an answer, nothing is held back. */
  const ours = () => {
    try {
      return session()
    } catch {
      return undefined
    }
  }
  const { form } = data.session as { form: { list: Forms } }
  const all = form.list
  const [changed, setChanged] = createSignal(0)
  /** Whether each one that the terminal has asked for waits. */
  const waits = new Map<string, boolean>()
  let wentBack = 0
  const isQuiet = () => Date.now() - Math.max(typed(), wentBack) >= QUIET
  /** The one that was on the screen last. */
  let asked: string | undefined
  const about = ({ metadata }: One) => (metadata?.swarm ?? {}) as Whole
  const isHeld = (session: string, one: One) => {
    if (!waits.has(one.id)) {
      // Whoever chose to read all of a question here has just pressed a key for that.
      const isWanted = asked !== undefined && about(one).whole?.question === asked
      waits.set(one.id, session === ours() && !isQuiet() && !isWanted)
    }
    return waits.get(one.id)
  }
  const shows: Forms = (session, ...where) => {
    changed()
    const found = all(session, ...where)
    return found?.some((one) => isHeld(session, one)) ? found.filter((one) => !isHeld(session, one)) : found
  }
  try {
    form.list = shows
  } catch {
    // Then the terminal shows each at once.
  }

  let before: string | undefined
  let shown: string | undefined
  let read = false
  let since = 0
  let hasPrompt = false
  const look = () => {
    const local = ours()
    if ((local !== before || isQuiet()) && [...waits.values()].includes(true)) {
      for (const id of waits.keys()) waits.set(id, false)
      setChanged((times) => times + 1)
    }
    before = local
    const now = local ? form.list(local)?.[0] : undefined
    const isAsking = keymap.mode.current() === ASKING
    // Something else can cover it, such as a dialog.
    if (now?.id !== shown || (now && !isAsking)) {
      if (now?.id !== shown) early = []
      shown = now?.id
      read = false
      since = Date.now()
    }
    if (now) asked = about(now).asks?.question
    if (Date.now() - since >= LONG_ENOUGH) read = true
    if (!now && !isAsking) hasPrompt = Boolean(renderer.currentFocusedEditor?.plainText)
  }

  /** Keys that did nothing, but belong to a prompt if more of it follows. */
  let early: (() => void)[] = []
  /** What the prompt gets once it's there again. */
  let later: (() => void)[] = []
  const handOver = () => {
    const isThere = keymap.mode.current() !== ASKING && renderer.currentFocusedEditor
    if (!isThere && Date.now() < wentBack + PATIENCE && !left.aborted) return void setTimeout(handOver, 5)
    const keys = later
    later = []
    if (isThere) for (const key of keys) key()
  }
  /** Has the questions leave, and the prompt get this and all that follows. */
  const goBack = (key: () => void) => {
    const local = ours()
    if (form.list !== shows || !local) return
    // A page of ours covers those with the whole text.
    for (const one of all(local) ?? []) if (!about(one).whole) waits.set(one.id, true)
    wentBack = Date.now()
    later = [...early, key]
    early = []
    setChanged((times) => times + 1)
    handOver()
  }

  /** Keeps something away from a question that nobody has read. `where` says what it's for, or nothing if it may pass. */
  const isKept = (event: KeyEvent | PasteEvent, again: () => void, where: () => "prompt" | "either" | "question" | undefined) => {
    look()
    // Whatever went wrong then, keys work again.
    if (Date.now() > wentBack + 2 * PATIENCE) later = []
    if (!later.length) {
      if (!shown || read) return
      since = Date.now()
      if (keymap.mode.current() !== ASKING) return
    }
    const place = later.length ? "prompt" : where()
    if (!place) return
    event.preventDefault()
    event.stopPropagation()
    if (later.length) later.push(again)
    else if (place === "prompt") goBack(again)
    else if (place === "either") early.push(again)
  }
  const whereTo = (event: KeyEvent) => {
    const { ctrl, meta, option, shift, name, sequence } = event
    const isPlain = !ctrl && !meta && !option && !event.super && !event.hyper
    if (hasPrompt) return ANSWERS.has(name) && (name === "tab" || (isPlain && !shift)) ? "question" : "prompt"
    if (isPlain) return CHOOSES.test(sequence) ? "either" : LETTERS.test(sequence) ? "prompt" : "question"
    if (ctrl && name === "v") return "prompt"
    const keys = `${ctrl ? "ctrl+" : ""}${meta || option ? "alt+" : ""}${shift ? "shift+" : ""}${name}`
    return [...CLOSES, ...keymap.shortcuts("app.exit")].includes(keys) ? "question" : undefined
  }
  const key = (event: KeyEvent) => isKept(event, () => void renderer.keyInput.processParsedKey(event), () => whereTo(event))
  const paste = (event: PasteEvent) => isKept(event, () => renderer.keyInput.processPaste(event.bytes, event.metadata), () => "prompt")
  // Before all others, because OpenCode would have used the key by then.
  renderer.keyInput.prependListener("keypress", key)
  renderer.keyInput.prependListener("paste", paste)
  const timer = setInterval(look, OFTEN)
  left.addEventListener("abort", () => {
    clearInterval(timer)
    renderer.keyInput.off("keypress", key)
    renderer.keyInput.off("paste", paste)
    if (form.list === shows) form.list = all
    setChanged((times) => times + 1)
  })
  return all
}
