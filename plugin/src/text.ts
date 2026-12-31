// The server's web pages use this file too.

// Characters that nobody sees, or that change the order of others.
const HIDDEN =
  /[\u0000-\u0008\u000b-\u001f\u007f-\u00a0\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u2000-\u200f\u2028-\u202f\u205f-\u206f\u2800\u3000\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb\u{e0000}-\u{e0fff}]/gu

const number = (one: string) => `⟨U+${one.codePointAt(0)?.toString(16).toUpperCase().padStart(4, "0")}⟩`

/** Text from an agent can hide what it says, so this shows such characters by their number. */
export const visible = (text: string) => text.replace(HIDDEN, number)

/** The same for a name or a pattern, where another line would look like another one. */
export const inLine = (text: string) => visible(text).replace(/[\t\n]/g, number)

/** The same for a name that a sentence has in “quotes”, which it could end by itself to say something else. */
export const asName = (name: string) => inLine(name).replace(/[“”„‟«»"]/g, number)

// What makes a terminal do something instead of showing it, and what reorders text.
const COMMANDS = /\u001b(?:\[[0-?]*[ -/]*[@-~]|[\]PX^_][^\u0007\u001b\u009c]*(?:\u0007|\u001b\\|\u009c)|[ -/]*[0-~])/g
const CONTROLS = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g

/** Leaves only text that is safe to show in a terminal, with its line breaks. */
export const plain = (text: string) => text.replace(/\r\n?/g, "\n").replace(COMMANDS, "").replace(CONTROLS, "")

/** What an agent does or wants to do, and which files it changed. */
const EXACT = new Set(["input", "similar", "path", "patch"])
/** The tool that it asks to use, and where that is. */
const ASKED = new Set(["name", "device", "server", "address", "does"])

/**
 * Makes everything in an answer safe to show, so that nothing later has to remember it.
 * What an agent does stays exact, because someone may decide by it: hidden characters
 * become visible there.
 */
export function safe(value: unknown, exact = false): unknown {
  if (typeof value === "string") return exact ? visible(value) : plain(value)
  if (Array.isArray(value)) return value.map((one) => safe(one, exact))
  if (value === null || typeof value !== "object") return value
  const asks = "type" in value && value.type === "asks"
  // What one agent of a plan would do, which the person approves.
  exact ||= "brief" in value
  const parts = new Map<string, unknown>()
  for (const [name, part] of Object.entries(value)) {
    let shown = visible(name)
    // Two names can look the same now, and neither may hide the other.
    while (parts.has(shown)) shown += " (another)"
    parts.set(shown, safe(part, exact || EXACT.has(name) || (asks && ASKED.has(name))))
  }
  return Object.fromEntries(parts)
}

/** A long number in parts that people can compare. */
export const inFours = (fingerprint: string) => fingerprint.match(/.{1,4}/g)?.join(" ") ?? ""

export const titleOf = ({ title }: { title: string }) => title.replace(/\s+/g, " ").trim() || "New session"

/** How long agents have worked. */
export const worked = (hours: number) => `worked for ${hours === 1 ? "an hour" : `${hours} hours`}`

/** Only the beginning of a long name. */
export const shortened = (text: string, most: number) => {
  const characters = [...text]
  return characters.length > most ? `${characters.slice(0, most - 1).join("").trimEnd()}…` : text
}

export const bytes = (amount: number) => {
  if (amount < 1024 ** 3) return `${Math.round(amount / 1024 ** 2)} MB`
  const gigabytes = amount / 1024 ** 3
  const [value, unit] = gigabytes >= 1000 ? [gigabytes / 1024, "TB"] : [gigabytes, "GB"]
  return `${value.toLocaleString(undefined, { maximumFractionDigits: value < 10 ? 1 : 0 })} ${unit}`
}

/** The same for files, which can be small. */
export const size = (amount: number) => {
  if (amount < 1024) return amount === 1 ? "1 byte" : `${amount} bytes`
  return amount < 1024 ** 2 ? `${Math.round(amount / 1024)} KB` : bytes(amount)
}
