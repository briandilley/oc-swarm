import { open, Problem } from "./api"
import { batches } from "./lines"

export type Size = { columns: number; rows: number }

/** What shows the terminal. */
export type Screen = {
  size: () => Size
  /** Forgets everything, as a new terminal. */
  clear: () => Promise<void>
  /** Returns once this is shown. Nothing answers what programs asked in old output. */
  write: (output: Uint8Array, old: boolean) => Promise<void>
}

export type State =
  | "open"
  /** Connects, and keeps trying. */
  | { waiting: string }
  /** Another page shows it now. */
  | "moved"
  | { exit: number }
  | { problem: string }

type Start = { view: string; from: number; fresh: boolean; before: string; oldUntil: number; taken: number }
/** Quiet terminals say from time to time that they are still running. */
type Event =
  | { start: Start }
  | { output: string }
  | { exit: number }
  | { moved: true }
  | { problem: string }
  | { running: true }

type View = { id: string; connection: AbortController; size: Size; shown: number; busy: boolean; due: boolean }

/** The server says something at least every 15 seconds. */
const SILENCE = 25_000
/** It drops pages that say nothing for 15 seconds. */
const SAY_SOMETHING_EVERY = 5_000
/** It waits for up to 10 seconds until something typed has arrived. */
const ANSWER_TIMEOUT = 13_000
/** How much output may be shown before the server hears of it. */
const SHOWN_AT_ONCE = 64 * 1024
/** Requests may have 64 KB, and this grows by a third on the way. */
const TYPED_AT_ONCE = 40_000
/** Nobody expects that something they typed longer ago still runs. */
const TOO_LATE = 60_000
/** When trying again doesn't help. */
const FINAL = [400, 401, 403, 404]
/** This view of the terminal is over. */
const GONE = 410

/**
 * Shows one terminal and types in it. Whatever breaks on the way, everything that is typed arrives
 * once, or the page hears that it may be lost.
 *
 * Only visible pages have a connection for output, because browsers allow just six at once without
 * HTTPS, for all their tabs together.
 */
export class Connection {
  /** Tells this page from others when it connects again. */
  private readonly page = crypto.randomUUID()
  private readonly left = new AbortController()
  private view: View | undefined
  /** Whether this page showed the terminal already, so it doesn't take it from another one. */
  private again = false
  /** How much output was shown. */
  private place: number | undefined
  private oldUntil = 0
  /** What may not have arrived, how much arrived before that, and since when it waits. */
  private typed = new Uint8Array()
  private taken = 0
  private since = 0
  private active = false
  private over = false

  constructor(
    private readonly path: string,
    private readonly screen: Screen,
    private readonly say: (state: State) => void,
    private readonly lost: () => void,
  ) {}

  /** Shows it, also if another page does. Returns once that is over. */
  async show() {
    this.over = false
    this.again = false
    let tries = 0
    while (true) {
      const wasHidden = document.visibilityState === "hidden"
      await visible(this.left.signal)
      if (this.left.signal.aborted) return
      // Someone who comes back uses it, also if they only look.
      this.active ||= wasHidden
      const slow = setTimeout(() => this.say({ waiting: "" }), 500)
      const end = await this.follow(() => {
        clearTimeout(slow)
        tries = 0
      })
      clearTimeout(slow)
      if (this.left.signal.aborted) return
      if (end !== undefined && !(end instanceof Problem)) {
        if (this.typed.length > 0 && !(typeof end === "object" && "exit" in end)) this.lost()
        this.typed = new Uint8Array()
        this.over = true
        return this.say(end)
      }
      if (document.visibilityState === "hidden") continue
      if (tries > 0) this.say({ waiting: end?.message ?? "" })
      await sleep(Math.min(250 + tries++ * 1000, 5000))
    }
  }

  /** Leaves the terminal, which goes on. */
  close() {
    this.left.abort()
  }

  type(text: string) {
    this.add(new TextEncoder().encode(text))
  }

  /** For old ways to report the mouse, which aren't text. */
  typeBytes(text: string) {
    this.add(bytesOf(text))
  }

  /** The person did something here, or the size changed. */
  touch(active: boolean) {
    this.active ||= active
    this.send()
  }

  private add(more: Uint8Array) {
    if (this.over) return
    if (this.typed.length === 0) this.since = Date.now()
    const all = new Uint8Array(this.typed.length + more.length)
    all.set(this.typed)
    all.set(more, this.typed.length)
    this.typed = all
    this.send()
  }

  /** Shows output until the connection breaks, or returns why it is over. */
  private async follow(started: () => void): Promise<State | Problem | undefined> {
    const connection = new AbortController()
    const stop = () => connection.abort()
    const hide = () => document.visibilityState === "hidden" && stop()
    document.addEventListener("visibilitychange", hide)
    this.left.signal.addEventListener("abort", stop)
    let silence = setTimeout(stop, SILENCE)
    const timer = setInterval(() => {
      if (this.view) this.view.due = true
      this.send()
    }, SAY_SOMETHING_EVERY)
    try {
      const size = this.screen.size()
      const show = { size, page: this.page, again: this.again, have: this.place }
      const response = await open("POST", this.path.replace(/\?|$/, "/show$&"), show, connection.signal)
      for await (const events of batches<Event>(response)) {
        clearTimeout(silence)
        silence = setTimeout(stop, SILENCE)
        for (const event of events) {
          if ("start" in event) {
            await this.start(event.start)
            this.view = { id: event.start.view, connection, size, shown: this.place!, busy: false, due: false }
            this.say("open")
            started()
            this.send()
          } else if ("output" in event) await this.print(bytesOf(atob(event.output)))
          else if ("moved" in event) return "moved"
          else if (!("running" in event)) return event
        }
      }
    } catch (error) {
      if (!(error instanceof Problem)) return undefined
      return FINAL.includes(error.status) ? { problem: error.message } : error
    } finally {
      clearTimeout(silence)
      clearInterval(timer)
      document.removeEventListener("visibilitychange", hide)
      this.left.signal.removeEventListener("abort", stop)
      this.view = undefined
      stop()
    }
    return undefined
  }

  private async start({ from, fresh, before, oldUntil, taken }: Start) {
    // Nothing more arrives through earlier connections, so the rest can follow safely.
    const arrived = taken - this.taken
    const known = arrived >= 0 && arrived <= this.typed.length
    const rest = known ? this.typed.subarray(arrived) : this.typed
    const drop = rest.length > 0 && (!known || Date.now() - this.since > TOO_LATE)
    if (drop) this.lost()
    this.typed = drop ? new Uint8Array() : new Uint8Array(rest)
    this.taken = taken
    if (fresh) {
      await this.screen.clear()
      await this.screen.write(bytesOf(atob(before)), true)
    }
    this.place = from
    this.oldUntil = oldUntil
    this.again = true
  }

  private async print(output: Uint8Array) {
    const place = this.place ?? 0
    const old = Math.min(Math.max(this.oldUntil - place, 0), output.length)
    if (old > 0) await this.screen.write(output.subarray(0, old), true)
    if (old < output.length) await this.screen.write(output.subarray(old), false)
    this.place = place + output.length
    this.send()
  }

  /** Sends what the server should know, one request after the other. */
  private async send() {
    const { view } = this
    if (!view || view.busy) return
    view.busy = true
    while (this.view === view) {
      const size = this.screen.size()
      const shown = this.place ?? 0
      const resized = size.columns !== view.size.columns || size.rows !== view.size.rows
      const isNews = this.typed.length > 0 || this.active || resized || view.due || shown - view.shown >= SHOWN_AT_ONCE
      if (!isNews) break
      const typed = this.typed.subarray(0, TYPED_AT_ONCE)
      const input = { at: this.taken, typed: base64(typed), size, shown, active: this.active || typed.length > 0 }
      this.active = false
      view.due = false
      try {
        const signal = AbortSignal.any([view.connection.signal, AbortSignal.timeout(ANSWER_TIMEOUT)])
        const response = await open("POST", `/terminal-input/${view.id}`, input, signal)
        const { taken } = (await response.json()) as { taken: number }
        // Otherwise the next connection says how much arrived.
        if (this.view !== view) break
        this.typed = this.typed.slice(taken - this.taken)
        this.taken = taken
        this.since = Date.now()
        view.size = size
        view.shown = shown
      } catch (error) {
        view.due = true
        // Why it is over, and the last output, may still be on their way here.
        if (error instanceof Problem && error.status === GONE) {
          if (this.view === view) this.view = undefined
          break
        }
        // The request may have arrived. The server knows, so sending it again is safe.
        if (error instanceof Problem && error.status === 0) await sleep(1000)
        else view.connection.abort()
      }
    }
    view.busy = false
  }
}

/** Leaves only text, line breaks and tabs. */
export const withoutControls = (text: string) => text.replace(/\r\n?/g, "\n").replace(/[^\P{Cc}\n\t]/gu, "")

/** The Enter key sends this for a new line. */
export const asKeys = (text: string) => text.replaceAll("\n", "\r")

const sleep = (time: number) => new Promise((wake) => setTimeout(wake, time))

const visible = (left: AbortSignal) =>
  new Promise<void>((resolve) => {
    const look = () => {
      if (document.visibilityState === "hidden" && !left.aborted) return
      document.removeEventListener("visibilitychange", look)
      left.removeEventListener("abort", look)
      resolve()
    }
    document.addEventListener("visibilitychange", look)
    left.addEventListener("abort", look)
    look()
  })

const bytesOf = (text: string) => Uint8Array.from(text, (character) => character.charCodeAt(0))
const base64 = (bytes: Uint8Array) => btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""))
