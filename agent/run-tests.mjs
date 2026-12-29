// Runs all of our tests, or only these files:
//
//   npm test
//   node run-tests.mjs tests/titles.test.mjs
//
// It's `node --test`, and also says how the process of a file ended. Node 24 can crash when all tests of
// a file have passed already (nodejs/node#67984), and then only says "test failed". Such a file runs
// once more, and has to end well then. One with a test that failed or never finished isn't repeated.

import { globSync } from "node:fs"
import { relative, resolve } from "node:path"
import { run } from "node:test"
import { spec } from "node:test/reporters"

/** Returns what went wrong in which file, and whether that was only its end. */
async function runTests(files) {
  const all = new Map(files.map((file) => [file, { begun: 0, passed: 0, failed: 0, broken: false, end: undefined }]))
  const events = run({ files, concurrency: true })
  // Node also reports each file by its path, as if it were a test.
  const count = (what) => ({ name, file }) => name !== file && all.get(file)[what]++
  events.on("test:enqueue", count("begun")).on("test:pass", count("passed"))
  events.on("test:fail", (test) => {
    const { name, file, todo, details: { error } } = test
    if (name !== file) return count(todo === undefined ? "failed" : "passed")(test)
    // Without these two, it's about something else, such as a mistake in `after`.
    if (error.signal || error.exitCode) all.get(file).end = error.signal ?? `code ${error.exitCode}`
    else all.get(file).broken = true
  })
  let works = false
  events.on("test:summary", ({ file, success }) => {
    if (!file) works = success
  })
  for await (const text of events.compose(spec)) process.stdout.write(text)

  const wrong = []
  for (const [file, { begun, passed, failed, broken, end }] of all) {
    const unfinished = begun - passed - failed
    // Node doesn't mind the last one, if the process ended with 0.
    if (!failed && !unfinished && !broken && !end) continue
    const onlyItsEnd = !!end && passed > 0 && !failed && !unfinished && !broken
    wrong.push({ file, onlyItsEnd })
    const says = [`tests passed: ${passed}`, `failed: ${failed}`, `never finished: ${unfinished}`]
    if (broken) says.push("it failed outside of them")
    if (end) says.push(`its process ended with ${end}`)
    console.log(`${relative("", file)}: ${says.join(", ")}`)
  }
  return { works, wrong }
}

const chosen = process.argv.slice(2)
const files = (chosen.length ? chosen : globSync("tests/*.test.{mjs,ts}").sort()).map((file) => resolve(file))
const { works, wrong } = await runTests(files)
let failed = wrong.some(({ onlyItsEnd }) => !onlyItsEnd) || (!works && !wrong.length)
for (const { file, onlyItsEnd } of wrong) {
  if (!onlyItsEnd) continue
  console.log(`\nOnce more: ${relative("", file)}`)
  const again = await runTests([file])
  if (!again.works || again.wrong.length) failed = true
}
process.exitCode = failed ? 1 : 0
