// What people paste after they signed in at OpenAI: the address of a page that couldn't open. It is
// long, and phones only show its start, so much can go wrong while they copy it. The agent daemon,
// OpenCode and the server's web pages all use this file, so that they say the same.

const HERE = "127.0.0.1"
const CALLBACK = "/auth/callback"
/** What the daemon makes for each link. OpenAI sends it back. */
const STATE = /^[\w-]{43}$/

/** What went wrong, and what to do. None of these ends the sign-in. */
export const MISTAKES = {
  nothing: "Paste the address of the page that didn't open.",
  onlyStart:
    "That's only the start of the address. Tap or click the address on that page, so that you see all of it, and copy it again.",
  noEnd: "The end of the address is missing. Copy all of it again. Your sign-in is still open.",
  openAI:
    "That's OpenAI's page from before. Sign in there first. Then copy the address of the page that doesn't open.",
  ourPage: "That's the address of this page. Copy the one of the page that didn't open.",
  search: "That's a search. Go back to the page that didn't open, and copy its address there.",
  onlyPart: `That's only a part of it. Copy the whole address. It starts with http://${HERE}.`,
  another: `That isn't the address of the page that didn't open. It starts with http://${HERE}.`,
  earlier: "This address is from an earlier sign-in. Open OpenAI's page again and copy the new address.",
}

export type Pasted = { address: string; problem?: undefined } | { problem: string }

/**
 * Finds the address in what someone pasted, also in quotes, after other text, or with line breaks in
 * it. If it's there several times, the first whole one counts. `ourPage` is the host of the web page
 * where they paste it.
 *
 * Whether the daemon waits for this answer, only the daemon knows.
 */
export function readPasted(text: string, ourPage?: string): Pasted {
  // Notes and messages break long lines, and some add characters that nobody sees.
  const all = text.replace(/[\s\u200b-\u200f\u2060]/g, "")
  if (!all) return { problem: MISTAKES.nothing }
  const elsewhere = /^["'<(“„«]*(https?:\/\/(?!127\.0\.0\.1(?![\d.])).*)/i.exec(all)?.[1]
  if (elsewhere) return { problem: whatElse(URL.parse(elsewhere), ourPage) }
  // Some browsers leave out the start when they copy it, and some make it https.
  const starts = [...all.matchAll(/(?:https?:\/\/)?127\.0\.0\.1(?![\d.])/gi)]
  const found = starts.map(({ index, 0: start }, at) =>
    readOne(`http://${HERE}${all.slice(index + start.length, starts[at + 1]?.index)}`),
  )
  const whole = found.find(({ problem }) => !problem) ?? found[0]
  if (whole) return whole
  const isPart = /(^|[?&])(code|state|client_id)=/.test(all) || /^[\w.-]{20,}$/.test(all)
  return { problem: isPart ? MISTAKES.onlyPart : MISTAKES.another }
}

function whatElse(url: URL | null, ourPage: string | undefined) {
  if (url && url.host === ourPage) return MISTAKES.ourPage
  if (/(^|\.)(openai|chatgpt)\.com$/.test(url?.hostname ?? "")) return MISTAKES.openAI
  return url?.search.includes(HERE) ? MISTAKES.search : MISTAKES.another
}

function readOne(text: string): Pasted {
  const url = URL.parse(text.replace(/["'<>“”„«»`].*$/, "").replace(/[).,;\]]+$/, ""))
  if (!url) return { problem: MISTAKES.another }
  const has = (name: string) => !!url.searchParams.get(name)
  if (!url.search && CALLBACK.startsWith(url.pathname)) return { problem: MISTAKES.onlyStart }
  if (url.pathname !== CALLBACK) return { problem: MISTAKES.another }
  if (!STATE.test(url.searchParams.get("state") ?? "") || !(has("code") || has("error"))) return { problem: MISTAKES.noEnd }
  return { address: url.href }
}
