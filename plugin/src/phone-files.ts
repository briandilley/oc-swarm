// Files that OpenCode Mobile sent before a prompt. The server already has them, and gives them to the prompt that names
// them. In the container for phones, there is nothing but these names.

import { inLine } from "./text.ts"

/** Where the app believes that it put a file. The server takes no other form. */
const PLACE = /^\/tmp\/uploads\/([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})\/([^/]+)$/

type Prompt = { text: string; metadata?: Record<string, unknown> }

/**
 * What to send of a prompt, and the IDs of its files. The app also has a line in the text for each file, which would lead the
 * agent to a place where nothing is. Only lines for files that the app itself names as attached go, so whatever a person
 * wrote stays.
 */
export function fromPhone({ text, metadata }: Prompt): { text: string; files: string[] } {
  const attached = Array.isArray(metadata?.attachments) ? metadata.attachments : []
  const files: string[] = []
  const names: string[] = []
  for (const { path } of attached as { path?: unknown }[]) {
    const [, id, name] = (typeof path === "string" && PLACE.exec(path)) || []
    if (!id || !name) continue
    files.push(id)
    names.push(inLine(name))
    text = withoutLine(text, `Attached file: \`${path}\``)
  }
  // The server takes no prompt without a text.
  return { text: files.length && !text.trim() ? names.join(", ") : text, files }
}

/** A name can have line breaks, so this doesn't look at one line after the other. */
function withoutLine(text: string, line: string) {
  const at = `\n${text}\n`.lastIndexOf(`\n${line}\n`)
  if (at < 0) return text
  const [before, after] = [text.slice(0, Math.max(0, at - 1)), text.slice(at + line.length)]
  return at === 0 ? after.replace(/^\n/, "") : before + after
}
