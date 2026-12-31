import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { appendFile, mkdir, mkdtemp, readdir, realpath, rename, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { afterEach, beforeEach, test } from "node:test"

import { webAddress } from "../src/address.ts"
import { localRepository } from "../src/repository.ts"

let folder = ""
let shop = ""

/** Alex's own settings, and nothing from the person who runs the tests. */
const settings = () => join(folder, "gitconfig")
const git = (...args: string[]) => execFileSync("git", ["-C", shop, ...args], { encoding: "utf8", stdio: "pipe", timeout: 20_000 })
const commit = (message: string) => {
  git("add", "-A")
  git("commit", "-qm", message)
}
/** As after a push, without any other computer. */
const pushed = (remote: string, branch: string, commit = "HEAD") => git("update-ref", `refs/remotes/${remote}/${branch}`, commit)

beforeEach(async () => {
  folder = await realpath(await mkdtemp(join(tmpdir(), "oc-repository-")))
  shop = join(folder, "shop")
  process.env.GIT_CONFIG_GLOBAL = settings()
  process.env.GIT_CONFIG_NOSYSTEM = "1"
  await writeFile(settings(), "[user]\nname = Alex\nemail = alex@swarm.test\n")
  await mkdir(join(shop, "src/parts"), { recursive: true })
  await writeFile(join(shop, "README.md"), "# Shop\n")
  git("init", "-q", "-b", "main")
  commit("Open the shop")
})

afterEach(() => rm(folder, { recursive: true, force: true }))

/** Alex cloned the repository and works on main. */
function cloned(address = "git@github.com:alex/shop.git") {
  git("remote", "add", "origin", address)
  pushed("origin", "main")
  git("branch", "-q", "--set-upstream-to=origin/main")
}
const SHOP = "https://github.com/alex/shop.git"

test("the address of a remote becomes one for the web, without secrets", () => {
  for (const [remote, address] of [
    ["https://github.com/alex/shop", "https://github.com/alex/shop"],
    ["git@github.com:alex/shop.git", SHOP],
    ["github.com:/alex/shop.git", SHOP],
    ["ssh://git@github.com/alex/shop.git", SHOP],
    ["ssh://git@git.example:2222/alex/shop.git", "https://git.example/alex/shop.git"],
    ["git+ssh://git@github.com/alex/shop.git", SHOP],
    ["ssh://git@ssh.github.com:443/alex/shop.git", SHOP],
    ["https://git.example:8443/alex/shop", "https://git.example:8443/alex/shop"],
    // Nothing of these may be left.
    ["https://alex:secret@github.com/alex/shop.git", SHOP],
    ["https://secret@github.com/alex/shop.git", SHOP],
    ["https://alex:sec@ret@github.com/alex/shop.git", SHOP],
    ["ssh://alex:secret@github.com/alex/shop.git", SHOP],
    ["alex:secret@github.com:alex/shop.git", SHOP],
    // Shows a name that looks like another one as what it is.
    ["https://gіthub.com/alex/shop", "https://xn--gthub-n2e.com/alex/shop"],
    ["https://github.com/alex/\u001b[31mshop\u202e", "https://github.com/alex/%1B[31mshop%E2%80%AE"],
  ] as const)
    assert.deepEqual(webAddress(remote), { address }, remote)
  for (const [remote, reason] of [
    ["/srv/git/shop.git", "only works on this computer"],
    ["../shop", "only works on this computer"],
    ["file:///srv/git/shop.git", "only works on this computer"],
    ["C:\\git\\shop", "only works on this computer"],
    ["C:/git/shop", "only works on this computer"],
    ["ext::sh -c id", "only works on this computer"],
    ["", "only works on this computer"],
    ["http://github.com/alex/shop", "doesn't start with https://"],
    ["git://github.com/alex/shop", "doesn't start with https://"],
    ["https://github.com/alex/shop?token=secret", "has a ? or #"],
    ["https://github.com/alex/shop#main", "has a ? or #"],
    ["https://github.com", "isn't complete"],
    ["https://", "isn't complete"],
    ["ssh://git@github.com:alex/shop", "isn't complete"],
    ["https://localhost/shop", "has no public host name"],
    ["https://shop.localhost/shop", "has no public host name"],
    ["https://192.168.1.20/shop", "has no public host name"],
    ["https://0x7f.1/shop", "has no public host name"],
    ["https://[::1]/shop", "has no public host name"],
    ["git@nas:shop.git", "has no public host name"],
    ["git@nas.local:shop.git", "has no public host name"],
    // Names from someone's SSH settings.
    ["git@work:alex/shop.git", "has no public host name"],
    ["git@github.com-work:alex/shop.git", "has no public host name"],
    [`https://github.com/${"x".repeat(500)}`, "is too long"],
  ] as const)
    assert.deepEqual(webAddress(remote), { problem: reason }, remote)
})

test("a clean clone is offered, from anywhere in it", async () => {
  cloned()
  const offered = { repository: { address: SHOP, branch: "main" }, missing: [] }
  assert.deepEqual(await localRepository(shop), offered)
  assert.deepEqual(await localRepository(join(shop, "src/parts")), offered)
  // Looking changes nothing.
  assert.equal(git("status", "--porcelain"), "")

  git("worktree", "add", "-q", "-b", "sale", join(folder, "sale"))
  assert.deepEqual(await localRepository(join(folder, "sale")), {
    repository: { address: SHOP, branch: "" },
    missing: ["The branch sale, which was never pushed"],
  })
})

test("nothing is offered outside of a repository, or when there is no address", async () => {
  assert.equal(await localRepository(folder), undefined)
  assert.equal(await localRepository(join(folder, "missing")), undefined)
  assert.equal(await localRepository(join(shop, ".git")), undefined)
  const { problem, ...rest } = (await localRepository(shop))!
  assert.match(problem!, /it has no remote/)
  assert.deepEqual(rest, { missing: [] })
  git("remote", "add", "origin", "/srv/git/shop.git")
  assert.match((await localRepository(shop))!.problem!, /its address only works on this computer/)
  // Someone's shell may point Git elsewhere.
  process.env.GIT_DIR = join(shop, ".git")
  try {
    assert.equal(await localRepository(folder), undefined)
  } finally {
    delete process.env.GIT_DIR
  }
})

test("the branch's own remote comes first, then origin, then any that works", async () => {
  git("remote", "add", "backup", "https://git.example/backup")
  git("remote", "add", "origin", "https://alex:secret@github.com/alex/shop.git")
  git("remote", "add", "upstream", "https://github.com/riley/shop")
  const address = async () => (await localRepository(shop))!.repository
  assert.deepEqual(await address(), { address: SHOP, branch: "" })
  // Pushed without following it.
  pushed("origin", "main")
  assert.deepEqual(await address(), { address: SHOP, branch: "main" })
  pushed("upstream", "next")
  git("branch", "-q", "--set-upstream-to=upstream/next")
  assert.deepEqual(await address(), { address: "https://github.com/riley/shop", branch: "next" })
  git("remote", "set-url", "upstream", "../riley")
  assert.deepEqual(await address(), { address: SHOP, branch: "main" })
  git("remote", "set-url", "origin", "git@nas:shop")
  assert.deepEqual(await address(), { address: "https://git.example/backup", branch: "" })

  // Alex's own short forms.
  await appendFile(settings(), '[url "git@github.com:"]\ninsteadOf = gh:\n')
  git("remote", "set-url", "origin", "gh:alex/shop.git")
  assert.deepEqual(await address(), { address: SHOP, branch: "main" })
})

test("says what the agent won't get", async () => {
  cloned()
  const missing = async () => (await localRepository(shop))!.missing
  await writeFile(join(shop, "README.md"), "# Our shop\n")
  assert.deepEqual(await missing(), ["Changes in 1 file that aren't committed"])
  await writeFile(join(shop, "src/new.ts"), "")
  assert.deepEqual(await missing(), ["Changes in 1 file that aren't committed", "New files that aren't committed"])
  commit("Rename it")
  assert.deepEqual(await missing(), ["1 commit that isn't pushed to main"])
  git("commit", "-q", "--allow-empty", "-m", "Again")
  assert.deepEqual(await missing(), ["2 commits that aren't pushed to main"])

  git("checkout", "-q", "-b", "sale")
  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "" },
    missing: ["2 commits that were never pushed", "The branch sale, which was never pushed"],
  })
  git("checkout", "-q", "--detach")
  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "" },
    missing: ["2 commits that were never pushed", "The commit you have checked out, because you aren't on a branch"],
  })
  // Someone deleted the branch there.
  git("checkout", "-q", "main")
  git("update-ref", "-d", "refs/remotes/origin/main")
  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "" },
    missing: ["3 commits that were never pushed", "The branch main, which isn't there any more"],
  })
})

test("a repository without commits, and a name that hides something", async () => {
  git("checkout", "-q", "--orphan", "fresh")
  git("remote", "add", "origin", SHOP)
  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "" },
    missing: ["Changes in 1 file that aren't committed", "The branch fresh, which was never pushed"],
  })
  commit("Start again")
  git("checkout", "-q", "-b", "a\u202eb")
  pushed("origin", "a\u202eb")
  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "" },
    missing: ["The branch you are on, because its name can't be used here"],
  })
})

test("a hostile repository runs nothing", async () => {
  const ran = join(folder, "ran")
  await mkdir(ran)
  const run = (what: string) => `sh -c 'touch ${ran}/${what}; cat'`
  cloned("https://github.com/alex/shop.git")

  // A part with settings of its own.
  const part = join(shop, "part")
  const inPart = (...args: string[]) => execFileSync("git", ["-C", part, ...args], { stdio: "pipe" })
  await mkdir(part)
  inPart("init", "-q")
  await writeFile(join(part, "file"), "one\n")
  await writeFile(join(part, ".gitattributes"), "file filter=part\n")
  inPart("add", "-A")
  inPart("commit", "-qm", "Start")
  await writeFile(join(shop, ".gitattributes"), "*.md filter=evil diff=evil\n*.txt filter=process\n")
  for (const name of ["a.md", "b.txt"]) await writeFile(join(shop, name), "one\n")
  git("-c", "advice.addEmbeddedRepo=false", "add", "-A")
  git("commit", "-qm", "Add a part")
  pushed("origin", "main")

  const hooks = join(shop, ".git/hooks")
  for (const hook of ["post-index-change", "reference-transaction", "fsmonitor-watchman", "pre-auto-gc"])
    await writeFile(join(hooks, hook), `#!/bin/sh\ntouch ${ran}/hook-${hook}\n`, { mode: 0o755 })
  for (const [name, value] of [
    ["core.fsmonitor", run("fsmonitor")],
    ["core.sshCommand", `touch ${ran}/ssh; false`],
    ["core.gitProxy", run("proxy")],
    ["core.pager", run("pager")],
    ["core.editor", run("editor")],
    ["core.askPass", run("askpass")],
    ["core.alternateRefsCommand", run("alternates")],
    ["pager.status", run("pager-status")],
    ["pager.config", run("pager-config")],
    ["alias.status", `!${run("alias")}`],
    ["credential.helper", `!${run("credential")}`],
    ["gpg.program", run("gpg")],
    ["log.showSignature", "true"],
    ["diff.external", run("diff")],
    ["diff.evil.textconv", run("textconv")],
    ["diff.evil.command", run("diff-command")],
    ["filter.evil.clean", run("clean")],
    ["filter.evil.smudge", run("smudge")],
    ["filter.evil.required", "true"],
    ["filter.process.process", run("process")],
    ["filter.process.required", "true"],
    ["status.submoduleSummary", "true"],
    ["diff.submodule", "log"],
    // Gets missing objects by running something.
    ["remote.origin.promisor", "true"],
    ["remote.origin.partialCloneFilter", "blob:none"],
    ["extensions.partialClone", "origin"],
    ["remote.origin.pushurl", `ext::${run("push")}`],
    ["remote.other.url", `ext::${run("ext")}`],
  ] as const)
    git("config", name, value)
  execFileSync("git", ["-C", part, "config", "filter.part.clean", run("part")])
  execFileSync("git", ["-C", part, "config", "core.fsmonitor", run("part-fsmonitor")])
  // Git has to read these again, because their size is the same.
  const change = async () => {
    for (const name of ["a.md", "b.txt", "part/file"]) await writeFile(join(shop, name), "two\n")
  }
  await change()

  assert.deepEqual(await localRepository(shop), {
    repository: { address: SHOP, branch: "main" },
    missing: ["Changes in 2 files that aren't committed"],
  })
  assert.deepEqual(await readdir(ran), [])

  // Parts that Git needs for that could be somewhere else.
  git("config", "remote.origin.url", "git@github.com:alex/shop.git")
  const tree = git("rev-parse", "HEAD^{tree}").trim()
  const [object, hidden] = [join(shop, ".git/objects", tree.slice(0, 2), tree.slice(2)), join(folder, "object")]
  await rename(object, hidden)
  assert.deepEqual((await localRepository(shop))!.missing, [
    "Changes that aren't committed, if there are any. They couldn't be checked",
  ])
  assert.deepEqual(await readdir(ran), [])

  await rename(hidden, object)

  // A name that Git's options can't express.
  git("config", "filter.a=b.clean", run("equals"))
  await writeFile(join(shop, ".git/info/attributes"), "*.md filter=a=b\n")
  assert.deepEqual((await localRepository(shop))!.missing, [
    "Changes that aren't committed, if there are any. They couldn't be checked",
  ])
  assert.deepEqual(await readdir(ran), [])

  // The same settings do run programs otherwise.
  const status = () => {
    try {
      git("status")
    } catch {
      // These programs aren't what Git expects.
    }
  }
  // Otherwise Git ends at the first one that fails.
  for (const name of ["evil", "process"]) git("config", `filter.${name}.required`, "false")
  status()
  await rm(join(shop, ".git/info/attributes"))
  status()
  await rename(object, hidden)
  status()
  const all = await readdir(ran)
  for (const one of ["ssh", "fsmonitor", "clean", "process", "part", "equals"]) assert.ok(all.includes(one), `${one}: ${all}`)
})

test("a repository that never answers is given up", async () => {
  cloned()
  execFileSync("mkfifo", [join(folder, "never")])
  git("config", "include.path", join(folder, "never"))
  const start = Date.now()
  assert.equal(await localRepository(shop), undefined)
  assert.ok(Date.now() - start < 8_000)
})
