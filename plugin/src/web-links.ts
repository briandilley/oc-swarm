// OpenCode draws what a remote agent writes as Markdown. A link there can show only its text, and a click has OpenCode open
// whatever it leads to on this computer, such as a file or another program. It has no hook for links. So this changes the
// text that it draws, with a backslash where a link would begin. The server and the agent keep the text as it is.

const WEB = /^https?:\/\//i
/** What begins a block of code, a line of math, or HTML, also in a list or a quote. */
const FENCE = /^(\s*)(`{3,}|~{3,})(.*)$/
const FENCE_INSIDE = /^[\s>*+\-\d.)]*(?:`{3}|~{3})/
const HTML = /^[\s>*+\-\d.)]*</
/** These go on after an empty line. */
const LONG = /^[\s>*+\-\d.)]*(?:<(?:pre|script|style|textarea|[!?])|\$\$|\\\[)/i

/** An open line that may still become one of these. */
const UNDECIDED = /^[\s>*+\-\d.)]*(?:`{0,2}|~{0,2}|<[a-z!?]{0,8}|\$|\\|(?:`{3}|~{3}).*)$/i
/** Further into a line, nothing counts as code, and code can't be longer. Looking for its end takes too long there. */
const LONGEST_CODE = 5_000
/** The same for the text of a link. */
const LONGEST_LABEL = 1_000

type Fence = { indent: number; mark: string; isSure: boolean }

/**
 * Leaves only links to web pages, and only if their text doesn't look like another address. Everything else shows its
 * address as text. Code stays as it is, but only where it is certainly code.
 *
 * With `more`, the text isn't over yet. Then this ends before anything that depends on what follows, so that what it
 * returns later always begins with what it returned before.
 */
export function onlyWebLinks(text: string, more = false) {
  let out = ""
  let fence: Fence | undefined
  /** Whether this can't tell any more what is code. */
  let lost = false
  /** The same until the next empty line. */
  let unsure = false
  let html = false
  for (let at = 0; at < text.length; ) {
    const end = text.indexOf("\n", at)
    const isOpen = end < 0 && more
    const line = text.slice(at, end < 0 ? text.length : end)
    at = end < 0 ? text.length : end + 1
    const rest = end < 0 ? "" : "\n"
    const indent = line.length - line.trimStart().length
    if (isOpen && fence && !lost) {
      // It may still end the block, or what that is in.
      return fence.isSure && indent >= fence.indent && /[^\s`~]/.test(line) ? out + line : out
    }
    if (isOpen && UNDECIDED.test(line)) return out
    if (!line.trim()) {
      unsure = html = false
      out += line + rest
      continue
    }
    if (LONG.test(line) && !fence) lost = true
    if (HTML.test(line)) html = true
    const [, space = "", mark = "", info = ""] = FENCE.exec(line) ?? []
    if (fence && !lost) {
      const isEnd = mark.startsWith(fence.mark) && !info.trim() && space.length === fence.indent
      if (isEnd) {
        out += line + rest
        unsure = !fence.isSure
        fence = undefined
        continue
      }
      // Whatever the block was in may have ended, and the block with it.
      if (indent < fence.indent) lost = true
      else {
        out += fence.isSure ? line + rest : inText(line, false, true).text + rest
        continue
      }
    } else if (!lost && mark && !(mark[0] === "`" && info.includes("`"))) {
      if (html || space.includes("\t")) lost = true
      else {
        // With more space, it can be the rest of a paragraph.
        fence = { indent: space.length, mark, isSure: space.length < 4 }
        out += (fence.isSure ? line : inText(line, false, true).text) + rest
        continue
      }
    } else if (FENCE_INSIDE.test(line)) lost = true
    const done = inText(line, isOpen, lost || unsure || html)
    out += done.text + rest
    unsure ||= done.unsure
  }
  return out
}

/** The same for a line that isn't in a block of code. */
function inText(line: string, isOpen: boolean, unsure: boolean) {
  let out = ""
  let at = 0
  const take = (length: number) => {
    out += line.slice(at, at + length)
    at += length
  }
  /** What stands here, if that has this form. */
  const here = (form: RegExp) => {
    form.lastIndex = at
    return form.exec(line)
  }
  while (at < line.length) {
    const [plain] = here(/[^\\$`<\]@:]*/y)!
    take(plain.length)
    const char = line[at]
    if (!char) break
    const next = line[at + 1]
    if (isOpen && !next && char !== "@") break
    if (char === "\\") {
      // An escaped mark next to others is easy to misread.
      if ("`([".includes(next ?? " ")) unsure = true
      take(next === "]" ? 1 : 2)
    } else if (char === "$") {
      unsure = true
      take(1)
    } else if (char === "`") {
      const mark = here(/`+/y)![0]
      const code = codeAt(line, at, mark)
      // More of these may follow, and then it isn't the end.
      const canEnd = code ? at + code.length === line.length : at < LONGEST_CODE && line.length <= at + LONGEST_CODE
      if (isOpen && (canEnd || at + mark.length === line.length)) break
      // In a table, a cell ends at each of these, and code with it.
      if (!code || code.includes("|")) unsure = true
      take(unsure ? mark.length : code!.length)
    } else if (char === "<") {
      const [start, name, after] = here(/<([a-z][a-z0-9+.-]{0,40})?(.?)/iy)!
      if (isOpen && !after) break
      if (after === ":" && !/^https?$/i.test(name ?? "")) out += "\\"
      // What is in a tag isn't code.
      else if (name || after === "/" || after === "!" || after === "?") unsure = true
      take(start.length - after!.length)
    } else if (char === "]" && next === ":") {
      // The links that use it may stand above already, so nobody would see where they lead.
      out += "]\\:"
      at += 2
    } else if (char === "]" && next === "(") {
      const [, to = "", end] = here(/\]\(\s{0,100}<?([^\s<>)]{0,2000})(.?)/y)!
      if (isOpen && !end) break
      out += WEB.test(to) && saysWhere(labelBefore(line, at), to) ? "](" : "]\\("
      at += 2
    } else if (char === ":" && next === "/") {
      // OpenCode only makes a few of these a link. But which ones can change.
      const name = /[a-z0-9+.-]*$/i.exec(line.slice(Math.max(0, at - 40), at))![0]
      if (isOpen && line.length < at + 3) break
      if (line[at + 2] === "/" && !/^https?$/i.test(name)) out += "\\"
      take(1)
    } else {
      // It would become a link for writing an email, except in the address of a page.
      const before = line.slice(Math.max(0, at - 200), at)
      if (char === "@" && /[\w.+-]$/.test(before) && !/(?:https?:\/\/|www\.)[^\s<>|()[\]"'`*\\]*$/i.test(before)) out += "\\"
      take(1)
    }
  }
  return { text: out, unsure }
}

/** The code that begins here, if it ends in the same line. */
function codeAt(line: string, at: number, mark: string) {
  if (at >= LONGEST_CODE) return undefined
  const marks = /`+/g
  const part = line.slice(at, at + LONGEST_CODE)
  marks.lastIndex = mark.length
  for (let end = marks.exec(part); end; end = marks.exec(part))
    // At the end of this part, it may go on.
    if (end[0] === mark && marks.lastIndex < LONGEST_CODE) return part.slice(0, marks.lastIndex)
  return undefined
}

/** The text of a link that ends here, or nothing if that isn't clear. */
function labelBefore(line: string, end: number) {
  let depth = 0
  for (let at = end - 1; at >= Math.max(0, end - LONGEST_LABEL); at -= 1) {
    if (line[at] === "]") depth += 1
    else if (line[at] === "[" && (depth -= 1) < 0) return line.slice(at + 1, end)
  }
  return undefined
}

/** What can look like an address, also with characters that only look like a dot. */
const ADDRESS =
  /:\/\/|www\.|&#?\w+;|\\|\.[^\s\p{L}\p{N}]*\p{L}{2}|(?:\d+\.){3}\d|[\p{L}\p{N}][^\p{L}\p{N}\p{M}\s\x00-\x7f’]\p{L}{2}/iu

/** Whether nobody would take the text of a web link for another address. */
function saysWhere(label: string | undefined, to: string) {
  const text = label?.replace(/[*_~`]/g, "").trim()
  if (!text) return false
  if (!ADDRESS.test(text)) return true
  const [shown, real] = [text, to].map((one) => one.replace(WEB, "").toLowerCase()) as [string, string]
  if (!real.startsWith(shown)) return false
  return real.length === shown.length || shown.includes("/") || "/?#".includes(real[shown.length]!)
}
