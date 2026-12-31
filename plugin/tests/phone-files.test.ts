import assert from "node:assert/strict"
import { test } from "node:test"

import { fromPhone } from "../src/phone-files.ts"

const [one, two] = ["0b6e3c1e-7a53-4a4c-9d0c-0f6f3f0b7a11", "5f0f4b5e-0d0b-4b0e-8a55-6d1d1b7f3c22"]
const at = (id: string, name: string) => `/tmp/uploads/${id}/${name}`
const line = (path: string) => `Attached file: \`${path}\``
/** What the app sends for a prompt with these files. */
const prompt = (text: string, ...paths: string[]) => ({
  text,
  metadata: { attachments: paths.map((path) => ({ name: "x", mime: "video/quicktime", path })) },
})

test("the lines of a phone's files go, and the server hears which ones they are", () => {
  const [clip, notes] = [at(one, "clip 1.mov"), at(two, "Zoë\n`x`.pdf")]
  for (const [text, left] of [
    [`Look\n${line(clip)}\n${line(notes)}`, "Look"],
    [`Look\n\nand say\n${line(clip)}\n${line(notes)}`, "Look\n\nand say"],
    // What someone quoted, or the page that they looked at, comes after them.
    [`Look\n${line(clip)}\n${line(notes)}\nThe user quoted the following:\n> a`, "Look\nThe user quoted the following:\n> a"],
    [`${line(clip)}\n${line(notes)}\n\n<page url="x">\n\n</page>`, `\n<page url="x">\n\n</page>`],
    // Without any words, the files are what it is about.
    [`${line(clip)}\n${line(notes)}`, "clip 1.mov, Zoë⟨U+000A⟩`x`.pdf"],
    [`  \n${line(clip)}\n${line(notes)}`, "clip 1.mov, Zoë⟨U+000A⟩`x`.pdf"],
  ] as const)
    assert.deepEqual(fromPhone(prompt(text, clip, notes)), { text: left, files: [one, two] }, text)
})

test("what someone wrote stays as it is", () => {
  const clip = at(one, "clip.mov")
  // Without a word of the app about it, a line is only text.
  const own = `Look\n${line(clip)}`
  for (const metadata of [undefined, {}, { attachments: [] }, { attachments: "x" }, { attachments: [{}] }])
    assert.deepEqual(fromPhone({ text: own, ...(metadata && { metadata }) }), { text: own, files: [] })
  // Next to one of the app, too, and if it isn't a line of its own.
  const [first, inside] = [line(at(two, "clip.mov")), `Say "${line(clip)}" to me`]
  const text = `${first}\n${inside}\n${line(clip)}`
  assert.deepEqual(fromPhone(prompt(text, clip)), { text: `${first}\n${inside}`, files: [one] })
  assert.deepEqual(fromPhone(prompt(inside, clip)), { text: inside, files: [one] })
})

test("only files in the app's own form are ones that the server has", () => {
  for (const path of [
    "/etc/passwd",
    at(one, ""),
    at(one, "a/b"),
    at(one, "../a"),
    at(one.toUpperCase(), "a"),
    at("x", "a"),
    `/private${at(one, "a")}`,
    `${at(one, "a")}/`,
  ]) {
    const text = `Look\n${line(path)}`
    assert.deepEqual(fromPhone(prompt(text, path)), { text, files: [] }, path)
  }
})
