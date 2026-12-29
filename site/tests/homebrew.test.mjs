// site/homebrew/update, which writes the formula for Homebrew, with a stand-in for GitHub's program gh.
//   node --test site/tests/homebrew.test.mjs
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { afterEach, beforeEach, test } from "node:test"

const FILES = { "macos-arm64": "macprogram arm64", "macos-amd64": "macprogram amd64", "linux-arm64": "program arm64", "linux-amd64": "program amd64" }
const sum = (text) => createHash("sha256").update(text).digest("hex")
let folder
let tap
let releases = 0

/** `$GITHUB/releases` has a line for each version, `proven` what was really built, and the files are in a folder each. */
const GH = `#!/bin/sh
echo "$*" >> "$GITHUB/asked"
[ ! -e "$GITHUB/silent" ] || exit 1
case "$1 $2" in
  "api --paginate") sed -n 's/^out //p' "$GITHUB/releases" | while read -r tag age; do
    echo "$tag $age $(find "$GITHUB/$tag" -name 'oc-swarm-*.tar.gz' 2>/dev/null | wc -l | tr -d ' ')"
  done ;;
  "release download")
    while [ $# != 0 ]; do
      case $1 in v*) from=$GITHUB/$1 ;; --dir) to=$2 ;; --pattern) cp "$from"/$2 "$to/" || exit 1 ;; esac
      shift
    done ;;
  "attestation verify") grep -Fqx "$(cat "$3") $5 $7 $9" "$GITHUB/proven" ;;
  *) echo "Nobody expected gh $*" >&2; exit 1 ;;
esac
`
beforeEach(() => {
  folder = mkdtempSync(join(tmpdir(), "swarm-homebrew-"))
  tap = join(folder, "tap")
  for (const name of [tap, join(folder, "bin"), join(folder, "github")]) mkdirSync(name)
  copyFileSync(join(import.meta.dirname, "../homebrew/update"), join(tap, "update"))
  writeFileSync(join(folder, "bin/gh"), GH, { mode: 0o755 })
  writeFileSync(join(folder, "github/releases"), "")
  writeFileSync(join(folder, "github/proven"), "")
})
afterEach(() => rmSync(folder, { recursive: true, force: true }))

const github = (name) => join(folder, "github", name)
const formula = () => readFileSync(join(tap, "Formula/oc-swarm.rb"), "utf8")
const add = (name, text, first = false) => writeFileSync(github(name), first ? text + readFileSync(github(name), "utf8") : readFileSync(github(name), "utf8") + text)

/** Out for everybody, unless it is a draft or could still be changed. */
function release(version, state = "out", age = 86400 - 60 * releases++) {
  mkdirSync(github(`v${version}`))
  let lines = ""
  for (const [name, part] of Object.entries(FILES)) {
    const contents = `${name} ${version}`
    writeFileSync(github(`v${version}/oc-swarm-${name}.tar.gz`), contents)
    lines += `download ${part} sha256:${sum(contents)} ${contents.length}\n`
    const branch = version.includes("-") ? "develop" : "main"
    add("proven", `${contents} briandilley/oc-swarm briandilley/oc-swarm/.github/workflows/build.yml refs/heads/${branch}\n`)
  }
  writeFileSync(github(`v${version}/oc-swarm-downloads.txt`), lines)
  add("releases", `${state} v${version} ${age}\n`, true)
  // GitHub sorts them as text, and not by the time or the number.
  writeFileSync(github("releases"), readFileSync(github("releases"), "utf8").split(/(?<=\n)/).sort((one, other) => (one.split(" ")[1] < other.split(" ")[1] ? 1 : -1)).join(""))
}
function update() {
  const path = `${join(folder, "bin")}:${process.env.PATH}`
  const { status, stdout, stderr } = spawnSync("sh", [join(tap, "update")], { encoding: "utf8", env: { PATH: path, GITHUB: join(folder, "github") } })
  return { status, text: stdout + stderr }
}
function works(wanted) {
  const { status, text } = update()
  assert.equal(status, 0, text)
  assert.ok(text.includes(wanted), text)
}
function refuses(wanted) {
  const before = existsSync(join(tap, "Formula")) ? formula() : undefined
  const { status, text } = update()
  assert.equal(status, 1, text)
  assert.ok(text.includes(wanted) && text.includes("The formula stays as it is."), text)
  assert.equal(existsSync(join(tap, "Formula")) ? formula() : undefined, before)
}

test("has the newest beta until there is a stable version", () => {
  works("No version has the program yet, so there is no formula.")
  // It is from before there was a program.
  release("0.1.0-beta.8")
  for (const name of Object.keys(FILES)) rmSync(github(`v0.1.0-beta.8/oc-swarm-${name}.tar.gz`))
  works("No version has the program yet, so there is no formula.")
  assert.ok(!existsSync(join(tap, "Formula")))
  release("0.1.0-beta.9")
  release("0.1.0-beta.10")
  // Nobody sees the first of these, and somebody could still change the second.
  release("0.1.0-beta.11", "draft")
  release("0.1.0-beta.12", "changeable")
  works("The formula has 0.1.0-beta.10 now.")
  assert.match(formula(), /^ {2}version "0\.1\.0-beta\.10"$/m)
  for (const name of Object.keys(FILES)) {
    const url = `      url "https://github.com/briandilley/oc-swarm/releases/download/v0.1.0-beta.10/oc-swarm-${name}.tar.gz"\n`
    assert.ok(formula().includes(`${url}      sha256 "${sum(`${name} 0.1.0-beta.10`)}"\n`), name)
  }
  works("The formula has 0.1.0-beta.10 already.")
  // The next one came out without any program, and with a later one all is well again.
  release("0.1.0-beta.13")
  for (const name of Object.keys(FILES)) rmSync(github(`v0.1.0-beta.13/oc-swarm-${name}.tar.gz`))
  works("The formula has 0.1.0-beta.10 already.")
  release("0.1.0-beta.14")
  works("The formula has 0.1.0-beta.14 now, instead of 0.1.0-beta.10.")
  release("0.1.0")
  works("The formula has 0.1.0 now, instead of 0.1.0-beta.14.")
  release("0.1.1-beta.1")
  works("The formula has 0.1.0 already.")
  release("0.10.0")
  release("0.9.1")
  works("The formula has 0.10.0 now, instead of 0.1.0.")
})

test("stays as it is if anything about a version isn't right", () => {
  release("0.1.0-beta.1")
  works("The formula has 0.1.0-beta.1 now.")
  const proven = readFileSync(github("proven"), "utf8")
  release("0.1.0-beta.2")
  const file = github("v0.1.0-beta.2/oc-swarm-linux-arm64.tar.gz")
  const right = readFileSync(file)
  writeFileSync(file, "bad")
  refuses("The program for linux on arm64 isn't the one that belongs to 0.1.0-beta.2.")
  rmSync(file)
  refuses("Version 0.1.0-beta.2 has no program for linux on arm64.")
  writeFileSync(file, right)
  // Someone made this version by hand, or from another branch.
  const all = readFileSync(github("proven"), "utf8")
  writeFileSync(github("proven"), proven)
  refuses("Nothing proves that GitHub built the program for macos on arm64.")
  writeFileSync(github("proven"), all.replaceAll("develop", "mine"))
  refuses("Nothing proves")
  writeFileSync(github("proven"), all)
  writeFileSync(github("silent"), "")
  refuses("GitHub doesn't say which versions there are.")
  rmSync(github("silent"))
  works("The formula has 0.1.0-beta.2 now, instead of 0.1.0-beta.1.")
})

test("waits without a fuss if the proof comes a little later than the version", () => {
  release("0.1.0-beta.1")
  works("The formula has 0.1.0-beta.1 now.")
  const proven = readFileSync(github("proven"), "utf8")
  release("0.1.0-beta.2", "out", 600)
  const all = readFileSync(github("proven"), "utf8")
  writeFileSync(github("proven"), proven)
  works("The formula stays as it is until the next look.")
  assert.match(formula(), /"0\.1\.0-beta\.1"/)
  writeFileSync(github("proven"), all)
  // A file that isn't the right one never gets better.
  const file = github("v0.1.0-beta.2/oc-swarm-macos-arm64.tar.gz")
  const right = readFileSync(file)
  writeFileSync(file, "bad")
  refuses("isn't the one that belongs to 0.1.0-beta.2.")
  writeFileSync(file, right)
  works("The formula has 0.1.0-beta.2 now, instead of 0.1.0-beta.1.")
})

test("takes no name that could be something else", () => {
  release("0.1.0-beta.1")
  add("releases", 'out v0.1.0"; system("id") 5\nout v1.0 5\nout 2.0.0 5\nout v3.0.0\n', true)
  works("The formula has 0.1.0-beta.1 now.")
})
