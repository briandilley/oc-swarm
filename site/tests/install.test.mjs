// site/install in the shells that people have, against a stand-in for GitHub. Nothing here reaches the internet, and
// nothing gets installed on this computer: the script sees other folders instead of /usr/local and Homebrew's.
//   node --test site/tests/install.test.mjs
// On Linux with Docker, it also runs in Debian and Alpine. The sh of macOS is only on a Mac.
import assert from "node:assert/strict"
import { execFileSync, spawn } from "node:child_process"
import { createHash, randomBytes } from "node:crypto"
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import http from "node:http"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { after, before, beforeEach, describe, test } from "node:test"

const SCRIPT = readFileSync(join(import.meta.dirname, "../install"), "utf8")
/** Everything that it may need. So a test notices a tool that not everybody has. */
const TOOLS = `sh curl wget tar gzip sha256sum shasum perl mktemp uname sed grep sort head tail cut tr wc cat rm mkdir cp mv
  chmod readlink id sysctl ssl_client`.split(/\s+/)

const folder = mkdtempSync(join(tmpdir(), "swarm-install-"))
let github
let address
/** Versions that are out, with their files. */
let releases
/** What the feed shows, the newest first. GitHub puts tags without a release there too. */
let feed
let tags
let asked
/** Changes the answer to an address with this in it. */
let trouble

const sum = (bytes) => createHash("sha256").update(bytes).digest("hex")

/** An archive with a program that only knows its version. */
function archive(name, version, program = `#!/bin/sh\n# ${name}\necho "oc-swarm ${version}"\n`) {
  const at = mkdtempSync(join(folder, "made-"))
  writeFileSync(join(at, "oc-swarm"), program, { mode: 0o755 })
  writeFileSync(join(at, "LICENSE"), "MIT")
  writeFileSync(join(at, "licenses.txt"), "All")
  return execFileSync("tar", ["-czf", "-", "-C", at, "oc-swarm", "LICENSE", "licenses.txt"])
}

function release(version, { program } = {}) {
  const files = {}
  const lines = [`download server amd64 sha256:${"0".repeat(64)} 5`]
  for (const [part, system] of [["program", "linux"], ["macprogram", "macos"]])
    for (const arch of ["amd64", "arm64"]) {
      const name = `oc-swarm-${system}-${arch}.tar.gz`
      files[name] = archive(name, version, program)
      lines.push(`download ${part} ${arch} sha256:${sum(files[name])} ${files[name].length}`)
    }
  files["oc-swarm-downloads.txt"] = `${lines.join("\n")}\n`
  releases[version] = files
  tags.push(version)
  feed.unshift(version)
}

const linesOf = (version, change) => {
  const files = releases[version]
  files["oc-swarm-downloads.txt"] = change(files["oc-swarm-downloads.txt"])
}

/** As GitHub sends it, also what others can choose: names of branches in pull requests, and titles of tickets. */
const refs = () =>
  ["001e# service=git-upload-pack", `0000${"0".repeat(4)}${"a".repeat(40)} HEAD\0multi_ack thin-pack`]
    .concat(["refs/heads/v9.0.0", "refs/pull/7/head", ...tags.flatMap((tag) => [`refs/tags/v${tag}`, `refs/tags/v${tag}^{}`])].map((name) => `003f${"a".repeat(40)} ${name}`))
    .concat("0000")
    .join("\n")
const page = (version) => `<link rel="alternate" type="text/html" href="https://github.com/briandilley/oc-swarm/releases/tag/v${version}"/>`
const escaped = (text) => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll('"', "&quot;")
const atom = () =>
  `<?xml version="1.0" encoding="UTF-8"?>\n<feed>\n  <link type="text/html" rel="alternate" href="https://github.com/briandilley/oc-swarm/releases"/>\n${feed
    .slice(0, 10)
    .map((version) => `  <entry>\n    ${page(version)}\n    <title>OpenCode Swarm ${version}</title>\n    <content type="html">\n    ${escaped(page("9.9.9-beta.9"))}\n</content>\n  </entry>\n`)
    .join("")}</feed>\n`

before(async () => {
  github = http.createServer((request, answer) => {
    asked.push(request.url)
    const [, version, name] = request.url.match(/^\/alex\/swarm\/releases\/download\/v([^/]+)\/(.+)$/) ?? []
    const found =
      request.url === "/alex/swarm.git/info/refs?service=git-upload-pack" ? refs()
      : request.url === "/alex/swarm/releases.atom" ? atom()
      : version ? releases[version]?.[name]
      : undefined
    const how = trouble && request.url.includes(trouble.at) ? trouble.how : ""
    if (how === "busy") return answer.writeHead(503).end("Busy")
    if (found === undefined) return answer.writeHead(404).end("Not Found")
    const bytes = Buffer.from(found)
    if (how === "cut") {
      answer.writeHead(200, { "content-length": bytes.length })
      return answer.write(bytes.subarray(0, bytes.length >> 1), () => answer.destroy())
    }
    answer.end(how === "short" ? bytes.subarray(0, bytes.length >> 1) : how === "changed" ? Buffer.concat([bytes.subarray(0, -1), Buffer.from("x")]) : bytes)
  })
  await new Promise((ready) => github.listen(0, "127.0.0.1", ready))
  address = `http://127.0.0.1:${github.address().port}/alex/swarm`
})
after(() => {
  github.close()
  github.closeAllConnections()
  // A test that failed can leave a folder that nobody may write to.
  execFileSync("chmod", ["-R", "u+w", folder])
  rmSync(folder, { recursive: true, force: true })
})

/** Runs a program, with something to read, and says how it ended. Never blocks, because the stand-in is in this process. */
const start = (command, input = "") =>
  new Promise((done) => {
    const child = spawn(command[0], command.slice(1))
    let text = ""
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (data) => (text += data))
    child.stdin.on("error", () => {})
    child.stdin.end(input)
    child.on("error", (error) => done({ code: -1, text: String(error) }))
    child.on("close", (code) => done({ code, text }))
  })

const containers = []
after(() => containers.forEach((name) => execFileSync("docker", ["rm", "-fv", name], { stdio: "ignore" })))
/** The same folder, the same network and the same user as here, but another system. */
async function container(image) {
  const name = `swarm-install-${randomBytes(6).toString("hex")}`
  const user = `${process.getuid()}:${process.getgid()}`
  containers.push(name)
  const started = await start(["docker", "run", "-d", "--rm", "--init", "--name", name, "--network", "host", "--user", user, "-v", `${folder}:${folder}`, image, "sleep", "1800"])
  assert.equal(started.code, 0, started.text)
  return ["docker", "exec", "-i", name]
}

// Older versions of macOS only have shasum.
const computers = [{ name: `sh of this computer (${process.platform})`, prefix: async () => [], without: ["wget", ...(process.platform === "darwin" ? ["sha256sum"] : [])] }]
if (process.platform === "linux")
  computers.push(
    { name: "Debian with curl", image: "buildpack-deps:stable-curl", without: ["wget"] },
    { name: "Debian with wget", image: "buildpack-deps:stable-curl", without: ["curl"] },
    { name: "Alpine", image: "alpine:3.20", without: [] },
  )
else console.log("SKIPPED: the install command in Debian and Alpine, because this isn't Linux.")

for (const computer of computers)
  describe(computer.name, () => {
    let prefix
    let tools
    let root
    let script

    before(async () => {
      prefix = computer.image ? await container(computer.image) : []
      tools = mkdtempSync(join(folder, "tools-"))
      const wanted = TOOLS.filter((name) => !computer.without.includes(name)).join(" ")
      const linked = await start([...prefix, "sh", "-c", `for one in ${wanted}; do at=$(command -v "$one") && case $at in /*) ln -s "$at" "${tools}/$one" ;; esac; done; :`])
      assert.equal(linked.code, 0, linked.text)
      assert.ok(readdirSync(tools).length > 15, readdirSync(tools).join(" "))
    })

    beforeEach(() => {
      root = mkdtempSync(join(folder, "root-"))
      mkdirSync(join(root, "usr/local/bin"), { recursive: true })
      mkdirSync(join(root, "home"))
      mkdirSync(join(root, "bin"))
      mkdirSync(join(root, "tmp"))
      script = SCRIPT.replaceAll("/usr/local", `${root}/usr/local`).replaceAll("/opt/homebrew", `${root}/opt/homebrew`).replaceAll("/home/linuxbrew", `${root}/home/linuxbrew`)
      releases = {}
      feed = []
      tags = []
      asked = []
      trouble = undefined
      system("Linux", "x86_64")
      // Real root's rights are never needed here. This only gives them for that folder, and says that someone asked.
      program("sudo", `echo "asked for sudo"\nchmod u+w "${root}/usr/local/bin"\n"$@"\ncode=$?\nchmod u-w "${root}/usr/local/bin"\nexit $code`)
      release("0.1.0-beta.5")
      release("0.1.0-beta.6")
    })

    const at = (name) => join(root, name)
    const program = (name, text) => writeFileSync(at(`bin/${name}`), `#!/bin/sh\n${text}\n`, { mode: 0o755 })
    const system = (name, processor) => {
      program("uname", `case $1 in -s) echo ${name} ;; -m) echo ${processor} ;; esac`)
      program("sysctl", "exit 1")
    }
    const usual = () => at("usr/local/bin/oc-swarm")
    /** As people run it, with the script coming in through a pipe. */
    const install = (options = [], { path = `${at("bin")}:${tools}:${dirname(usual())}`, shell = "/bin/bash", from = address } = {}) =>
      start([...prefix, "env", "-i", `PATH=${path}`, `HOME=${at("home")}`, `TMPDIR=${at("tmp")}`, `SHELL=${shell}`, `SWARM_REPOSITORY=${from}`, "sh", "-s", "--", ...options], script)
    const everything = () => readdirSync(root, { recursive: true, withFileTypes: true }).filter((one) => !one.isDirectory()).map((one) => `${join(one.parentPath, one.name)} ${one.isFile() ? sum(readFileSync(join(one.parentPath, one.name))) : ""}`).sort()

    async function works(wanted, ...how) {
      const ended = await install(...how)
      assert.equal(ended.code, 0, ended.text)
      for (const one of [wanted].flat()) assert.ok(ended.text.includes(one), `"${one}" isn't in:\n${ended.text}`)
      assert.deepEqual(readdirSync(at("tmp")), [])
      return ended.text
    }
    /** Nothing at all may be different afterward, and it has to say so. */
    async function refuses(wanted, ...how) {
      const before = everything()
      const { code, text } = await install(...how)
      assert.equal(code, 1, text)
      for (const one of [wanted, "Nothing was changed."].flat()) assert.ok(text.includes(one), `"${one}" isn't in:\n${text}`)
      assert.deepEqual(everything(), before)
      return text
    }
    const contents = (file = usual()) => readFileSync(file, "utf8")

    test("takes the newest beta while there is no stable version, and says what comes next", async () => {
      const text = await works(["No stable version is out yet", "Downloading oc-swarm 0.1.0-beta.6 for Linux on Intel or AMD, 1 MB.", `Installed oc-swarm 0.1.0-beta.6: ${usual()}`, "\n  oc-swarm server "])
      assert.ok(!text.includes("sudo") && !text.includes("PATH"), text)
      assert.match(contents(), /oc-swarm-linux-amd64/)
      assert.deepEqual(readdirSync(dirname(usual())), ["oc-swarm"])
      const { text: mode } = await start([...prefix, "ls", "-l", usual()])
      assert.match(mode, /^-rwxr-xr-x/)
      assert.ok(asked.every((one) => one.startsWith("/alex/swarm")))
    })

    test("prefers a stable version, unless someone wants betas", async () => {
      release("0.9.0")
      release("0.10.0")
      release("0.11.0-beta.1")
      await works("Installed oc-swarm 0.10.0:")
      rmSync(usual())
      await works("Installed oc-swarm 0.10.0:", ["stable"])
      await works(`Installed oc-swarm 0.11.0-beta.1 in place of 0.10.0: ${usual()}`, ["beta"])
      // In whichever order the options come.
      await works("Installed oc-swarm 0.9.0:", ["--to", at("else/where"), "v0.9.0"])
      assert.match(contents(at("else/where/oc-swarm")), /0\.9\.0/)
    })

    test("takes the newest beta by its place and not by its number, and only once it is out", async () => {
      release("0.3.0-beta.1")
      release("0.2.0-beta.10")
      // The run that made this one ended in the middle, so there are no files.
      release("0.2.0-beta.11")
      delete releases["0.2.0-beta.11"]
      release("0.2.0")
      delete releases["0.2.0"]
      await works("Installed oc-swarm 0.2.0-beta.10:", ["beta"])
      rmSync(usual())
      await works("Installed oc-swarm 0.2.0-beta.10:")
      await refuses("There is no version 0.2.0, or it isn't out yet.", ["0.2.0"])
      await refuses("No stable version is out yet.", ["stable"])
    })

    test("finds the file for each computer", async () => {
      for (const [name, processor, file] of [["Linux", "aarch64", "linux-arm64"], ["Darwin", "x86_64", "macos-amd64"], ["Darwin", "arm64", "macos-arm64"]]) {
        system(name, processor)
        await works("Installed", ["0.1.0-beta.5", "--to", at(file)])
        assert.match(contents(at(`${file}/oc-swarm`)), new RegExp(`oc-swarm-${file}\\.`))
      }
      // A terminal for Intel programs on Apple silicon.
      system("Darwin", "x86_64")
      program("sysctl", "echo 1")
      await works("for macOS on Apple silicon", ["--to", at("translated")])
    })

    test("says which computers it isn't for", async () => {
      system("Linux", "riscv64")
      await refuses("There is no oc-swarm for this processor (riscv64)")
      for (const name of ["MINGW64_NT-10.0-26100", "MSYS_NT-10.0-26100", "CYGWIN_NT-10.0-26100"]) {
        system(name, "x86_64")
        await refuses("Windows isn't supported yet.")
      }
      system("FreeBSD", "amd64")
      await refuses("There is no oc-swarm for FreeBSD")
      assert.deepEqual(asked, [])
    })

    test("uses nothing that was changed or ended in the middle", async () => {
      const archive = "oc-swarm-linux-amd64.tar.gz"
      trouble = { at: archive, how: "changed" }
      await refuses("Stop: the download isn't what was built for version 0.1.0-beta.6")
      trouble = { at: archive, how: "cut" }
      await refuses("run this again.")
      trouble = { at: archive, how: "short" }
      await refuses("The download ended in the middle.")
      trouble = undefined
      linesOf("0.1.0-beta.6", (lines) => `${lines}download program amd64 sha256:${"1".repeat(64)} 5\n`)
      await refuses("names two different files")
      // Half of a line is none.
      linesOf("0.1.0-beta.6", () => `download program amd64 sha256:${"1".repeat(40)}`)
      await refuses("has no oc-swarm for Linux")
    })

    test("leaves the one from before alone if something goes wrong", async () => {
      await works("Installed oc-swarm 0.1.0-beta.5", ["0.1.0-beta.5"])
      trouble = { at: "oc-swarm-linux-amd64.tar.gz", how: "changed" }
      await refuses("so it wasn't used", ["beta"])
      trouble = undefined
      releases["0.1.0-beta.6"] = undefined
      release("0.1.0-beta.7", { program: "#!/bin/sh\necho 'This needs a newer macOS' >&2\nexit 1\n" })
      await refuses(["This needs a newer macOS", "oc-swarm 0.1.0-beta.7 doesn't start on this computer."], ["beta"])
      assert.match(contents(), /0\.1\.0-beta\.5/)
    })

    test("says so if GitHub can't be reached", async () => {
      await refuses("Check this computer's internet connection", [], { from: "http://127.0.0.1:1/alex/swarm" })
      await refuses("Check this computer's internet connection", ["beta"], { from: "http://127.0.0.1:1/alex/swarm" })
      for (const one of ["info/refs", "releases.atom", "downloads.txt", "linux-amd64"]) {
        trouble = { at: one, how: "busy" }
        await refuses("Check this computer's internet connection")
      }
    })

    test("asks for sudo only if it has to, and says so before", async () => {
      chmodSync(dirname(usual()), 0o555)
      const text = await works([`Writing to ${dirname(usual())} needs root's rights`, "--here", "asked for sudo", "Installed oc-swarm"])
      assert.ok(text.indexOf("--here") < text.indexOf("asked for sudo"))
      chmodSync(dirname(usual()), 0o755)
      rmSync(usual())
      chmodSync(dirname(usual()), 0o555)
      rmSync(at("bin/sudo"))
      await refuses(["You may not write to", "| sh -s -- beta --here"], ["beta"])
      program("sudo", "echo 'Sorry, try again.' >&2; exit 1")
      await refuses(["Sorry, try again.", "oc-swarm wasn't installed."], ["0.1.0-beta.5"])
      chmodSync(dirname(usual()), 0o755)
    })

    test("installs for one person without sudo, and says if the shell won't find it", async () => {
      chmodSync(dirname(usual()), 0o555)
      const mine = at("home/.local/bin/oc-swarm")
      const text = await works([`Installed oc-swarm 0.1.0-beta.6: ${mine}`, `Your shell doesn't look for programs in ${dirname(mine)}`, `echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile`, `  ${mine} server`], ["--here"], { shell: "/bin/zsh" })
      assert.ok(!text.includes("sudo"), text)
      await works(`fish_add_path "${at("fish")}"`, ["--to", at("fish")], { shell: "/usr/bin/fish" })
      const path = `${at("bin")}:${tools}:${dirname(mine)}`
      // Now that there is one, a newer one gets into the same place.
      await works(`Installed oc-swarm 0.1.0-beta.5 in place of 0.1.0-beta.6: ${mine}`, ["0.1.0-beta.5"], { path })
      assert.ok(!existsSync(usual()))
      chmodSync(dirname(usual()), 0o755)
      await works(`typing oc-swarm still starts another one, ${mine}`, ["--to", at("other")], { path })
    })

    test("does nothing if one is there already, and says how to update it", async () => {
      await works("Installed")
      const before = everything()
      asked = []
      await works(["oc-swarm 0.1.0-beta.6 is here already", "Nothing was changed.", "\n  oc-swarm update"])
      assert.deepEqual(asked, [])
      await works(["oc-swarm 0.1.0-beta.6 is here already", "Nothing was changed."], ["beta"])
      assert.deepEqual(everything(), before)
    })

    test("leaves one from Homebrew alone", async () => {
      for (const [bin, kept] of [["usr/local/bin", "usr/local/Cellar"], ["opt/homebrew/bin", "opt/homebrew/Cellar"]]) {
        mkdirSync(at(`${kept}/oc-swarm/0.1.0-beta.5/bin`), { recursive: true })
        mkdirSync(at(bin), { recursive: true })
        writeFileSync(at(`${kept}/oc-swarm/0.1.0-beta.5/bin/oc-swarm`), "#!/bin/sh\n", { mode: 0o755 })
        symlinkSync("../Cellar/oc-swarm/0.1.0-beta.5/bin/oc-swarm", at(`${bin}/oc-swarm`))
        const before = everything()
        for (const options of [[], ["beta"], ["--here"]]) await works(["from Homebrew", "Nothing was changed.", "brew upgrade oc-swarm"], options)
        assert.deepEqual(everything(), before)
        rmSync(at(`${bin}/oc-swarm`))
      }
      assert.deepEqual(asked, [])
    })

    test("doesn't guess what someone meant", async () => {
      await refuses(`"betas" is no version`, ["betas"])
      await refuses(`"0.1" is no version`, ["0.1"])
      await refuses(`"../../x" is no version`, ["../../x"])
      await refuses("Say which folder after --to.", ["--to"])
      mkdirSync(usual())
      await refuses("is a folder, so the program can't go there.")
      await works("--to <folder>", ["--help"])
      assert.deepEqual(asked, [])
    })

    test("says which tool is missing", async () => {
      const few = mkdtempSync(join(folder, "few-"))
      const has = (names) => names.forEach((name) => existsSync(join(few, name)) || symlinkSync(join(tools, name), join(few, name)))
      has(["sh", "sed", "grep", "tr", "cat"])
      const path = `${at("bin")}:${few}`
      await refuses("This needs curl or wget", [], { path })
      program("curl", "exit 1")
      await refuses("This needs sha256sum or shasum", [], { path })
      program("sha256sum", "exit 1")
      await refuses("This needs tar", [], { path })
    })

    test("half of the script does nothing", async () => {
      writeFileSync(at("install"), script)
      const before = everything()
      // The whole script is one character longer than the longest of these.
      const last = Buffer.byteLength(script) - 2
      const cuts = Array.from({ length: Math.ceil(last / 211) }, (_, one) => one * 211 + 1).concat(Array.from({ length: 40 }, (_, one) => last - one))
      const { text } = await start([...prefix, "env", "-i", `PATH=${at("bin")}:${tools}`, `HOME=${at("home")}`, `TMPDIR=${at("tmp")}`, `SWARM_REPOSITORY=${address}`, "sh", "-c",
        `for cut in ${cuts.join(" ")}; do head -c "$cut" "${at("install")}" | sh 2>/dev/null; done`])
      assert.equal(text, "")
      assert.deepEqual(everything(), before)
      assert.deepEqual(asked, [])
    })

    test("needs no other place for tests, and only trusts HTTPS", { skip: computer.name === "Alpine" }, async () => {
      if (!existsSync(join(tools, "curl"))) return
      program("curl", `echo "$*" >> "${at("asked")}"\nexit 6`)
      await start([...prefix, "env", "-i", `PATH=${at("bin")}:${tools}`, `HOME=${at("home")}`, "sh", "-s"], script)
      assert.match(contents(at("asked")), /--proto =https .* https:\/\/github\.com\/briandilley\/oc-swarm\.git\/info\/refs\?service=git-upload-pack\n$/)
    })
  })
