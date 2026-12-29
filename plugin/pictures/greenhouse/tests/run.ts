// Runs all tests, or only the files with one of these words in their names.
import { readdirSync } from "node:fs"
import { run } from "node:test"
import { spec } from "node:test/reporters"

const words = process.argv.slice(2)
const files = readdirSync(import.meta.dirname)
  .filter((name) => name.endsWith(".test.ts") && (!words.length || words.some((word) => name.includes(word))))
  .map((name) => `${import.meta.dirname}/${name}`)
run({ files })
  .on("test:fail", () => (process.exitCode = 1))
  .compose(new spec())
  .pipe(process.stdout)
