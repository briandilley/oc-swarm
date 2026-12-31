// Keeps a preview next to a session from taking what a person types for the agent.
//
// The page in the frame can ask the browser for the keyboard at any time, and some browsers give it. We only see that a
// field of ours lost it to the frame, so what the person did last has to say whether they wanted that.

/** How long after a key or a click in our page nobody can have gone to the frame by themselves, in milliseconds. They may use a
 * screen reader or find something on the page, and we hear of neither. */
const TYPING = 1_000
/** The same if they only have a mouse and it isn't over the frame. For five seconds after a click in there, Chromium lets that
 * page take the keyboard, so this is longer. */
const MOUSE_ELSEWHERE = 6_000
/** The same for a key if they use their fingers, because we don't hear of a tap in the frame either. */
const TAPPING = 500
/** The same after a tap, or if the mouse was over the frame all the time. */
const QUICK = 300

/** Keys that only change others. Someone may hold one while they type. */
const HELD = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock"])

/** Tab, the browser's own keys, and those of VoiceOver, which holds Control and Option. All of them can lead into the frame. */
const leads = (event: KeyboardEvent) =>
  event.key === "Tab" || /^F\d+$/.test(event.key) || (event.ctrlKey && event.altKey && !event.getModifierState("AltGraph"))

const NO_TEXT = ["button", "checkbox", "file", "radio", "range", "reset", "submit"]
/** Whether someone can type there. */
const isField = (target: HTMLElement) =>
  target instanceof HTMLTextAreaElement || (target instanceof HTMLInputElement && !target.readOnly && !NO_TEXT.includes(target.type))

/** Whether the browser is surely a Chromium that keeps a page in a frame from taking the keyboard, unless the person just used that
 * page. The rule below counts on how long that takes there. Another browser may say the same one day and take longer. */
export function browserKeepsKeyboard() {
  const { featurePolicy } = document as Document & { featurePolicy?: { features?(): string[] } }
  const { userAgentData } = navigator as Navigator & { userAgentData?: { brands?: { brand: string }[] } }
  const isChromium = userAgentData?.brands?.some(({ brand }) => brand === "Chromium") ?? false
  return isChromium && (featurePolicy?.features?.().includes("focus-without-user-activation") ?? false)
}

/** Calls `taken` with what lost the keyboard to this frame, if the person didn't go there. A key that waits for its
 * turn still arrives in the frame, so that has to take the frame away at once. */
export function guardKeyboard(frame: HTMLIFrameElement, taken: (loser: HTMLElement) => void) {
  // An input method may report every key as the same one. When it ends because someone left the field, it reports text, but no key.
  let last = { at: -Infinity, leads: false, isKey: false }
  let pointer = ""
  /** Since when the mouse is over the frame. */
  let over: number | undefined
  const key = (event: KeyboardEvent) => {
    if (!HELD.has(event.key)) last = { at: performance.now(), leads: leads(event), isKey: true }
  }
  const press = ({ pointerType }: PointerEvent) => {
    pointer = pointerType
    last = { at: performance.now(), leads: false, isKey: false }
  }
  const enter = ({ pointerType }: PointerEvent) => {
    if (pointerType === "mouse") over = performance.now()
  }
  const leave = () => (over = undefined)
  /** How long after what they did last it can't have been them. */
  const lasts = () => {
    if (last.leads || (over !== undefined && over > last.at)) return 0
    if (over !== undefined) return QUICK
    if (pointer && pointer !== "mouse") return last.isKey ? TAPPING : QUICK
    return pointer && !matchMedia("(any-pointer: coarse)").matches ? MOUSE_ELSEWHERE : TYPING
  }
  const left = ({ target }: FocusEvent) => {
    if (!(target instanceof HTMLElement)) return
    const isSoon = performance.now() - last.at < lasts()
    // Only then does the page know where the keyboard went.
    setTimeout(() => {
      if (document.activeElement !== frame) return
      // Nobody can click or tap into what they can't see.
      const isHidden = frame.getClientRects().length === 0
      if (isHidden || (isSoon && isField(target))) taken(target)
    })
  }
  const controller = new AbortController()
  const options = { capture: true, signal: controller.signal }
  window.addEventListener("keydown", key, options)
  window.addEventListener("pointerdown", press, options)
  document.addEventListener("focusout", left, options)
  frame.addEventListener("pointerenter", enter, options)
  frame.addEventListener("pointerleave", leave, options)
  return () => controller.abort()
}
