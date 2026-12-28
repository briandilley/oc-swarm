// Draws random Markdown as OpenCode does, and says which links it still has that don't lead to a web page. Also whether
// something that someone could read already changes while more of it arrives. OpenCode has to run this, because Node
// can't draw.

import { MarkdownRenderable, RGBA, SyntaxStyle } from "@opentui/core"
import { createTestRenderer } from "@opentui/core/testing"

import { onlyWebLinks } from "../src/web-links.ts"

const HOW_MANY = 2_000
const PARTS = [
  ..."[x](file:///e)|[x]|(file:///e)|[r]: file:///e|[r]|<file:///e>|](file:///e)|[|`|``|```|~~~|    |  | |- |1. |> |\\|<|<b>|</b>|<div>|<!--|-->|$|$$|\\(|\\)|\\[|# |a|word |!|\t|*|**|_|~~|<https://k.test/`>|[w](https://ok.test/a)|me@m.test|\"|'|&lt;|<a href=\"|\">|mailto:a@b.test|ftp://a.test|[^1]|[^1]: |:|- [ ] |://|x".split("|"),
  "|", "\n", "\n", "\n\n", "\n---\n", "\n===\n", "\n| a | b |\n|---|---|\n| ",
]

const { renderer, renderOnce } = await createTestRenderer({ width: 90, height: 40 })
const syntaxStyle = SyntaxStyle.fromStyles({ default: { fg: RGBA.fromHex("#ffffff") } }, renderer.nativeScene)

async function leadsElsewhere(content: string, math: boolean) {
  const all = new MarkdownRenderable(renderer, { content, syntaxStyle, conceal: true, extensions: math ? ["math"] : [] })
  renderer.root.add(all)
  await renderOnce()
  await renderOnce()
  const found = new Set<string>()
  for (let y = 0; y < 40; y += 1)
    for (let x = 0; x < 90; x += 1) {
      const link = renderer.getLinkAt(x, y)
      if (link && !/^https?:\/\//i.test(link)) found.add(link)
    }
  renderer.root.remove(all)
  all.destroy()
  return [...found]
}

// The same ones each time.
let seed = 7
const random = (below: number) => {
  seed = (seed * 48_271) % 2_147_483_647
  return seed % below
}
let before = 0
const wrong: object[] = []
for (let count = 0; count < HOW_MANY; count += 1) {
  const text = Array.from({ length: 2 + random(14) }, () => PARTS[random(PARTS.length)]).join("")
  const math = count % 2 === 0
  if ((await leadsElsewhere(text, math)).length) before += 1
  const links = await leadsElsewhere(onlyWebLinks(text), math)
  if (links.length) wrong.push({ text, links })
  let shown = ""
  for (let length = 1; length <= text.length + 1; length += 1) {
    const now = onlyWebLinks(text.slice(0, length), length <= text.length)
    if (!now.startsWith(shown)) wrong.push({ text: text.slice(0, length), shown, now })
    shown = now
  }
}
renderer.destroy()
console.log(JSON.stringify({ before, wrong: wrong.slice(0, 5) }))
process.exit(0)
