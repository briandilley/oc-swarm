// Whether the server can be reached, and when to try again if it can't. The server's web
// pages use this file too, so it only needs what every browser has.

/** An interruption that is shorter than this, such as a restart of the server, isn't worth
 * showing. In milliseconds, like all times here. */
const SHORT = 6_000
/** How often to look whether the computer slept, and how late that is afterwards. */
const LOOK = 2_000
const LATE = 5_000
/** Someone who types gives only one reason to try again in this time. */
const HURRIED = 3_000
const SOON = 500

type Stream = { heard: number; end: () => void; ended: boolean }

/** The connection to one server, as everything here sees it that uses it. */
export class Link {
  private readonly changed: (lost: boolean) => void
  private lost = false
  /** Since when nothing arrives, or 0. */
  private trouble = 0
  private reachedAt = 0
  private wokeAt = 0
  private hurriedAt = 0
  /** When it last looked at the clock. */
  private looked = 0
  private timer: ReturnType<typeof setTimeout> | undefined
  private readonly resting = new Set<() => void>()
  private readonly streams = new Set<Stream>()

  constructor(changed: (lost: boolean) => void) {
    this.changed = changed
  }

  /** Notices when the computer slept. Everything that waited for a time is late then, and
   * the connections from before are often gone without saying so. */
  watchClock(left: AbortSignal) {
    this.looked = Date.now()
    const timer = setInterval(() => this.look(), LOOK)
    left.addEventListener("abort", () => {
      clearInterval(timer)
      clearTimeout(this.timer)
    })
  }

  private look() {
    const now = Date.now()
    const slept = this.looked > 0 && now - this.looked > LOOK + LATE
    if (this.looked) this.looked = now
    if (slept) this.wake()
    return slept
  }

  /** Something arrived. */
  reached() {
    this.look()
    this.reachedAt = Date.now()
    if (!this.trouble) return
    const since = this.trouble
    this.trouble = 0
    clearTimeout(this.timer)
    this.say(false)
    // Another network leaves old connections silent, without ending them.
    this.renew(since)
  }

  /** A request from this time got no answer. */
  failed(started: number) {
    this.look()
    if (this.trouble) return
    // Not from before the last answer. A slow request says nothing about the others.
    this.trouble = Math.max(started, this.reachedAt, this.wokeAt)
    this.sayLater()
  }

  private sayLater() {
    clearTimeout(this.timer)
    const wait = Math.max(0, this.trouble + SHORT - Date.now())
    this.timer = setTimeout(() => this.look() || this.say(true), wait)
  }

  private say(lost: boolean) {
    if (lost === this.lost) return
    this.lost = lost
    this.changed(lost)
  }

  /** The computer slept or has another network, so whatever was known before is old. */
  wake() {
    this.wokeAt = Date.now()
    if (this.trouble) {
      this.trouble = this.wokeAt
      if (!this.lost) this.sayLater()
    }
    this.renew(Infinity)
  }

  /** The person did something, so they may not want to wait. */
  hurry() {
    if (!this.trouble || Date.now() - this.hurriedAt < HURRIED) return
    this.hurriedAt = Date.now()
    for (const go of [...this.resting]) go()
  }

  /** Whether the person did something after this time, while there was trouble. */
  hurriedAfter = (time: number) => this.hurriedAt > time

  /** Tries everything again now that waits, or that heard nothing since then. */
  private renew(since: number) {
    for (const stream of [...this.streams]) {
      if (stream.heard > since) continue
      stream.ended = true
      stream.end()
    }
    for (const go of [...this.resting]) go()
  }

  /** Has `end` run when an answer that goes on, or that is still to come, has to be asked for
   * again. Then `ended` is true, and its failure says nothing about the connection. */
  follow(end: () => void) {
    const stream: Stream = { heard: Date.now(), end, ended: false }
    this.streams.add(stream)
    return {
      heard: () => void (stream.heard = Date.now()),
      ended: () => stream.ended,
      over: () => void this.streams.delete(stream),
    }
  }

  /** Waits for a time, but not once there is a reason to go on. Says whether there was. */
  rest(wait: number, left: AbortSignal) {
    return new Promise<boolean>((done) => {
      const end = (early: boolean) => {
        clearTimeout(timer)
        left.removeEventListener("abort", stop)
        this.resting.delete(go)
        done(early)
      }
      const stop = () => end(false)
      const go = () => end(true)
      const timer = setTimeout(stop, left.aborted ? 0 : wait)
      left.addEventListener("abort", stop)
      this.resting.add(go)
    })
  }
}

/** How long to wait between requests for the same thing: as usual while that works, and
 * longer each time while it doesn't. */
export class Pace {
  private readonly link: Link
  private readonly usual: number
  private readonly longest: number
  private wait: number
  /** When the last wait ended, and the attempt after it began. */
  private began = Date.now()

  constructor(link: Link, usual: number, longest: number) {
    this.link = link
    this.usual = this.wait = usual
    this.longest = longest
  }

  async rest(worked: boolean, left: AbortSignal) {
    // They can't end an attempt that is under way, so it is the wait after it that starts over.
    const hurried = this.link.hurriedAfter(this.began)
    if (worked) this.wait = this.usual
    else this.wait = Math.min(Math.max(hurried ? this.usual : this.wait * 2, SOON), this.longest)
    // By chance a bit longer, so that not all clients of a server return at the same moment.
    if (await this.link.rest(this.wait * (1 + Math.random() / 2), left)) this.wait = this.usual
    this.began = Date.now()
  }
}
