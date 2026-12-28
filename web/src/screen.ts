import "@xterm/xterm/css/xterm.css"

import { FitAddon } from "@xterm/addon-fit"
import { SearchAddon } from "@xterm/addon-search"
import { type ILink, Terminal } from "@xterm/xterm"

import { asKeys, type Screen, type Size, withoutControls } from "./terminal"

type Happens = {
  /** Keys, as programs expect them. */
  typed: (text: string) => void
  typedBytes: (text: string) => void
  /** Several lines, which the program would take as if someone typed them. */
  asks: (text: string) => void
  link: (address: string) => void
  selected: (any: boolean) => void
  /** The person did something, or the size changed. */
  touched: (active: boolean) => void
  /** There is something new to see. */
  written: () => void
}

/** Draws a terminal and reads the keyboard. */
export class TerminalScreen implements Screen {
  private readonly terminal = new Terminal({
    fontSize: 13,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
    scrollback: 10_000,
    cursorBlink: true,
    theme: { background: "#1a1b1e" },
  })
  private readonly fit = new FitAddon()
  private readonly finder = new SearchAddon()
  private readonly resized = new ResizeObserver(() => this.fit.fit())
  private readonly listening = new AbortController()
  private old = false

  constructor(
    box: HTMLElement,
    private readonly happens: Happens,
  ) {
    const { terminal } = this
    terminal.loadAddon(this.fit)
    terminal.loadAddon(this.finder)
    answerOnlyHarmless(terminal, () => this.old)
    terminal.registerLinkProvider({ provideLinks: (row, found) => found(linksIn(terminal, row, happens.link)) })
    terminal.open(box)
    this.fit.fit()
    this.resized.observe(box)
    terminal.onResize(() => happens.touched(false))
    terminal.onWriteParsed(happens.written)
    terminal.onSelectionChange(() => happens.selected(terminal.hasSelection()))
    terminal.onBinary(happens.typedBytes)
    terminal.onData((text) => {
      // Some keyboards of phones insert a whole clipboard this way.
      const isInserted = text.length > 1 && !text.startsWith("\x1b") && /[\r\n]/.test(text)
      if (isInserted) this.paste(text)
      else happens.typed(text)
    })
    terminal.attachCustomKeyEventHandler((event) => {
      // Ctrl+C and Ctrl+V belong to the program, so these copy and paste, except on a Mac.
      if (!event.ctrlKey || !event.shiftKey || !["KeyC", "KeyV"].includes(event.code)) return true
      if (event.type === "keydown" && event.code === "KeyC") {
        event.preventDefault()
        if (terminal.hasSelection()) navigator.clipboard.writeText(terminal.getSelection())
      }
      return false
    })
    const { signal } = this.listening
    // Before xterm.js sees it, which would keep characters that end a paste too early.
    const paste = (event: ClipboardEvent) => {
      event.preventDefault()
      event.stopPropagation()
      this.paste(event.clipboardData?.getData("text/plain") ?? "")
    }
    box.addEventListener("paste", paste, { capture: true, signal })
    box.addEventListener("pointerdown", () => happens.touched(true), { signal })
  }

  close() {
    this.listening.abort()
    this.resized.disconnect()
    this.terminal.dispose()
  }

  size(): Size {
    return { columns: this.terminal.cols, rows: this.terminal.rows }
  }

  async clear() {
    // Ends a character or sequence that never arrived as a whole.
    await this.write(new Uint8Array([0x18]), true)
    this.terminal.reset()
  }

  write(output: Uint8Array, old: boolean) {
    this.old = old
    return new Promise<void>((resolve) => {
      if (this.listening.signal.aborted) return resolve()
      this.listening.signal.addEventListener("abort", () => resolve(), { once: true })
      this.terminal.write(output, resolve)
    })
  }

  focus() {
    this.terminal.focus()
  }

  /** Programs that know about pasting get it as one piece. Others would run each line. */
  paste(text: string) {
    const safe = withoutControls(text)
    if (this.terminal.modes.bracketedPasteMode) this.happens.typed(`\x1b[200~${asKeys(safe)}\x1b[201~`)
    else if (safe.includes("\n")) this.happens.asks(safe)
    else this.happens.typed(safe)
  }

  arrow(letter: "A" | "B" | "C" | "D") {
    this.happens.typed((this.terminal.modes.applicationCursorKeysMode ? "\x1bO" : "\x1b[") + letter)
  }

  /** Selects the next place with this text. Returns whether there is one. */
  find(text: string, back: boolean) {
    return back ? this.finder.findPrevious(text) : this.finder.findNext(text)
  }

  selection() {
    return this.terminal.getSelection()
  }

  /** The first link in it, for those who can't point at one. */
  firstLink() {
    const { length } = this.terminal.buffer.active
    for (let row = 1; row <= length; row++) {
      const [link] = linksIn(this.terminal, row, this.happens.link)
      if (link) return link.text
    }
    return undefined
  }

  /** Everything it still has. */
  text() {
    const { active } = this.terminal.buffer
    let text = ""
    for (let n = 0; n < active.length; n++) {
      const line = active.getLine(n)!
      const goesOn = active.getLine(n + 1)?.isWrapped
      text += line.translateToString(!goesOn) + (goesOn ? "" : "\n")
    }
    return text.trimEnd()
  }
}

/**
 * Whatever a terminal answers looks like typed text to programs. So it only says what it is and
 * where its cursor is, which shells need, and nothing that a program can choose. When old output
 * is shown again, whoever asked has its answer already.
 */
function answerOnlyHarmless(terminal: Terminal, isOld: () => boolean) {
  const never = () => true
  const { parser } = terminal
  parser.registerCsiHandler({ final: "c" }, isOld)
  parser.registerCsiHandler({ final: "n" }, isOld)
  parser.registerCsiHandler({ prefix: "?", final: "n" }, isOld)
  // Versions and modes.
  parser.registerCsiHandler({ prefix: ">", final: "c" }, never)
  parser.registerCsiHandler({ prefix: "=", final: "c" }, never)
  parser.registerCsiHandler({ prefix: ">", final: "q" }, never)
  parser.registerCsiHandler({ intermediates: "$", final: "p" }, never)
  parser.registerCsiHandler({ prefix: "?", intermediates: "$", final: "p" }, never)
  parser.registerDcsHandler({ intermediates: "$", final: "q" }, never)
  // Colors may change, but nobody hears which they are.
  for (const color of [4, 10, 11, 12]) parser.registerOscHandler(color, (text) => text.includes("?"))
  // Titles, links with another text than their address, and the clipboard.
  for (const other of [0, 1, 2, 8, 52]) parser.registerOscHandler(other, never)
}

const LINK = /https?:\/\/[^\s"'<>`]*[^\s"'<>`.,:;!?)\]}]/g
/** Rows to look at for the rest of a link. */
const LONGEST_LINK = 50

/** Whole links, also when the program broke them itself at the edge, as sign-ins often do. */
function linksIn(terminal: Terminal, row: number, open: (address: string) => void): ILink[] {
  const { cols } = terminal
  const { active } = terminal.buffer
  const text = (y: number) => active.getLine(y)?.translateToString(true) ?? ""
  const goesOn = (y: number) => {
    const next = active.getLine(y + 1)
    if (!next || next.isWrapped) return Boolean(next)
    return active.getLine(y)?.getCell(cols - 1)?.getChars().trim() !== "" && /^(?!https?:)\S/.test(text(y + 1))
  }
  let first = row - 1
  let last = row - 1
  while (first > 0 && row - first < LONGEST_LINK && goesOn(first - 1)) first--
  while (last - row < LONGEST_LINK && goesOn(last)) last++
  let all = ""
  const places: { x: number; y: number }[] = []
  for (let y = first; y <= last; y++) {
    const line = active.getLine(y)
    for (let x = 0; line && x < cols; x++) {
      const cell = line.getCell(x)
      // The second half of a wide character.
      if (!cell || cell.getWidth() === 0) continue
      const characters = cell.getChars() || " "
      all += characters
      for (const _ of characters.split("")) places.push({ x: x + 1, y: y + 1 })
    }
  }
  return [...all.matchAll(LINK)].map((found) => ({
    text: found[0],
    range: { start: places[found.index]!, end: places[found.index + found[0].length - 1]! },
    activate: () => open(found[0]),
  }))
}
