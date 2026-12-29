import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { join } from "node:path"
import { test } from "node:test"

import { onlyWebLinks } from "../src/web-links.ts"
import { opencode } from "./opencode.ts"

const same = (...all: string[]) => {
  for (const one of all) assert.equal(onlyWebLinks(one), one)
}

test("links that don't lead to a web page show their address instead", () => {
  const all = {
    "[a](file:///a)": "[a]\\(file\\:///a)",
    "![a](file:///a.png)": "![a]\\(file\\:///a.png)",
    "<file:///a>": "\\<file\\:///a>",
    "<mailto:me@a.test>": "\\<mailto:me\\@a.test>",
    "[a]\n\n[a]: file:///a": "[a]\n\n[a]\\: file\\:///a",
    "[a](../a) [b](//a.test) [c](vscode://a) [d](&#102;ile:///a)": "[a]\\(../a) [b]\\(//a.test) [c]\\(vscode\\://a) [d]\\(&#102;ile\\:///a)",
    "ftp://a.test me@a.test": "ftp\\://a.test me\\@a.test",
    // A second backslash would take the first one away.
    "\\\\<file:///a>": "\\\\\\<file\\:///a>",
  }
  for (const [text, shown] of Object.entries(all)) assert.equal(onlyWebLinks(text), shown)
  same("[the docs](https://a.test/b)", "https://a.test/@me/b@c", "<https://a.test>", "Map<string, number>")
})

test("a web link never looks like another one", () => {
  same("[a.test](https://a.test/b)", "[https://a.test/b](https://a.test/b?c)", "[Don't re-read v1.2](https://a.test)", "[Más información](https://a.test)")
  for (const [text, to] of [
    ["https://good.test", "https://evil.test"],
    ["good.test", "https://good.test.evil.test"],
    ["good.test", "https://good.test:x@evil.test"],
    ["**good**.test", "https://evil.test"],
    ["good&#46;test", "https://evil.test"],
    ["good․test", "https://evil.test"],
    ["10.0.0.1", "https://evil.test"],
    ["", "https://evil.test"],
  ])
    assert.equal(onlyWebLinks(`[${text}](${to})`), `[${text}]\\(${to})`)
})

test("code stays as it is, but only where it is certainly code", () => {
  same(
    "Use `[a](file:///a)` here",
    "`a` and `[a](file:///a)`, or ``[`a`](file:///a)``",
    "```md\n[a](file:///a)\nif a[0]: b\n```\n",
    "- a\n\n  ```py\n  if a[0]: b\n  ```\n",
    "~~~\n```\n[a](file:///a)\n~~~",
  )
  const link = "[a](file:///a)"
  for (const text of [
    // The code began a line earlier, and ends where this seems to begin.
    `a \` b\nc \` ${link} \``,
    // Each cell of a table is on its own.
    `| \` | ${link} \` |`,
    // The list ended, and its code with it.
    `- a\n  \`\`\`\nb ${link}`,
    `> \`\`\`\n${link}`,
    `\\\`${link}\``,
    `para\n    \`\`\`\n${link}`,
  ])
    assert.ok(!onlyWebLinks(text).includes("]("), text)
})

test("a very long line doesn't change what is there already either", () => {
  const word = "`a` [b](file:///c) ``d`e`` f "
  for (const text of [word.repeat(500), `${word}\`${"a ".repeat(6_000)}\` ${word}`, `${"a".repeat(4_990)}${word}`]) {
    let shown = ""
    for (let length = 1; length <= text.length; length += 7) {
      const now = onlyWebLinks(text.slice(0, length), true)
      assert.ok(now.startsWith(shown), `${length}`)
      shown = now
    }
    assert.ok(onlyWebLinks(text).startsWith(shown))
  }
})

test("no text takes long, whatever a remote agent writes", () => {
  const long = ["`a``b", "[", "](", "<a", "a@", "a://", " ", "``` a\n", "1.", `](${" ".repeat(100)}`].map((part) => part.repeat(100_000))
  const began = performance.now()
  for (const text of long) for (const more of [false, true]) onlyWebLinks(text, more)
  assert.ok(performance.now() - began < 10_000)
})

test("OpenCode draws no link that leads elsewhere, and nothing changes that it already shows", () => {
  const plugin = join(import.meta.dirname, "..")
  // Has OpenCode run a program instead of itself.
  const env = { ...process.env, BUN_BE_BUN: "1" }
  const run = ["run", join(plugin, "tests/drawn-links.ts")]
  const { before, wrong } = JSON.parse(execFileSync(opencode, run, { env, encoding: "utf8" }))
  assert.deepEqual(wrong, [])
  // Otherwise this would prove nothing.
  assert.ok(before > 200, `${before}`)
})
