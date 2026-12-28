import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"

import { contentsOf, find, LARGEST, looksSecret, nameOf, pathsIn } from "../src/paths.ts"
import { sendFile } from "../src/server.ts"

let home: string
before(async () => {
  home = await realpath(await mkdtemp(join(tmpdir(), "oc-files-")))
})
after(() => rm(home, { recursive: true, force: true }))

test("what terminals paste for dropped files is read as paths", () => {
  const read = (text: string, system: NodeJS.Platform, ...paths: string[]) =>
    assert.ok(pathsIn(text, system).some((one) => JSON.stringify(one) === JSON.stringify(paths)), `${text}: ${JSON.stringify(pathsIn(text, system))}`)
  read("/home/alex/a.png", "linux", "/home/alex/a.png")
  read("/Volumes/Work/shot\\ one\\ \\(2\\).png ", "darwin", "/Volumes/Work/shot one (2).png")
  read("'/home/alex/shot one.png' ", "linux", "/home/alex/shot one.png")
  read("'/home/alex/it'\\''s.png'", "linux", "/home/alex/it's.png")
  read('"/home/alex/shot one.png"', "linux", "/home/alex/shot one.png")
  read("/Volumes/Work/shot one.png", "darwin", "/Volumes/Work/shot one.png")
  read("/Volumes/Work/at 3.04\u202fPM.png", "darwin", "/Volumes/Work/at 3.04\u202fPM.png")
  read("/a/one.png /a/two\\ b.png", "linux", "/a/one.png", "/a/two b.png")
  read("/a/one.png\n/a/two b.png\r\n", "linux", "/a/one.png", "/a/two b.png")
  read("file:///a/shot%20one.png\nfile://localhost/a/b.png", "linux", "/a/shot one.png", "/a/b.png")
  read('"C:\\Work\\shot one.png"', "win32", "C:\\Work\\shot one.png")
  read("C:\\Work\\new.png", "win32", "C:\\Work\\new.png")
  read("file:///C:/Work/a%20b.png", "win32", "C:\\Work\\a b.png")
})

test("nothing else is taken for a path, or even looked up", () => {
  for (const text of ["", "  ", "a.png", "./a.png", "~/a.png", "Look at /a/b.png", "'/a/b.png", "https://a.test/b.png", "file://nas/a.png", "file:///a%2fb.png", "/a\0b", "/a\x1b[2J", "/dev/tty", "//dev/tty", "/a/../proc/self/environ", "/sys/kernel", `/${"a".repeat(30_000)}`])
    assert.deepEqual(pathsIn(text, "linux"), [], text)
  // Looking on the network would sign in there with Alex's name.
  for (const text of ["\\\\nas\\share\\a.png", "//nas/share/a.png", '"\\\\nas\\share\\a.png"', "\\\\.\\pipe\\x", "\\\\?\\C:\\a.png", "\\??\\C:\\a", "file://nas/share/a.png", "file:////nas/share/a.png", "C:a.png", "/a/b.png", "\\a.png"])
    assert.deepEqual(pathsIn(text, "win32"), [], text)
})

test("only ordinary files are found, and all of them or none", async () => {
  const at = (name: string) => join(home, name)
  await mkdir(at("folder"))
  await writeFile(at("notes.txt"), "notes")
  await symlink(at("notes.txt"), at("link.txt"))
  await symlink("/dev/zero", at("zero"))
  await symlink(at("nowhere"), at("broken"))
  execFileSync("mkfifo", [at("pipe")])
  assert.deepEqual(await find([at("notes.txt"), at("link.txt")]), [
    { path: at("notes.txt"), real: at("notes.txt") },
    { path: at("link.txt"), real: at("notes.txt") },
  ])
  for (const name of ["folder", "missing", "zero", "broken", "pipe", "notes.txt/x"])
    assert.equal(await find([at("notes.txt"), at(name)]), undefined, name)
})

test("a file is read as it is, unless it is too large or someone else's", async () => {
  const file = async (name: string, contents: string | Buffer) => {
    const path = join(home, name)
    await writeFile(path, contents)
    return { path, real: path }
  }
  const notes = await file("a.txt", "notes")
  assert.equal(new TextDecoder().decode(await contentsOf(notes, 5)), "notes")
  await assert.rejects(contentsOf(notes, 4), /up to 20 MB together/)
  assert.equal((await contentsOf(await file("empty", ""), 5)).length, 0)
  await assert.rejects(contentsOf(await file("big", Buffer.alloc(LARGEST + 1)), LARGEST), /^Error: big has 20 MB\. The files/)
  // It became something else after Alex agreed to it.
  const link = join(home, "swapped")
  await symlink(notes.path, link)
  await assert.rejects(contentsOf({ path: link, real: link }, 5), /can't be read/)
  await assert.rejects(contentsOf({ path: home, real: home }, 5), /isn't a file any more/)
  if (process.getuid?.() !== 0) {
    await chmod(notes.path, 0)
    await assert.rejects(contentsOf(notes, 5), /doesn't let OpenCode read a\.txt/)
  }
})

test("names and folders that often hold secrets are noticed, also behind a link", () => {
  const secret = (path: string, real = path) => looksSecret({ path, real })
  for (const path of ["/h/.env", "/h/.ssh/config", "/h/server.pem", "/h/SERVER.KEY", "/h/id_ed25519", "/h/id_rsa.pub", "/h/a.p12", "/h/a.pfx", "/h/a.kdbx", "/h/a.keystore", "/h/a.jks", "/h/credentials", "/h/Credentials.json", "/h/Library/Keychains/login", "/h/production.env", "/h/a.ppk", "/h/work.ovpn", "/h/prod.tfvars", "/h/terraform.tfstate", "/h/kubeconfig", "/h/kubeconfig.yaml", "C:\\Work\\.aws\\config"])
    assert.ok(secret(path), path)
  for (const path of ["/h/a.png", "/h/key.png", "/h/my-credentials.txt", "/h/pem/a.txt", "/h/a.b/c.txt", "/h/valid_.txt", "/h/environment", "/h/a.envelope"])
    assert.ok(!secret(path), path)
  assert.ok(secret("/h/notes.txt", "/h/.ssh/id_rsa"))
  assert.ok(secret("/h/id_rsa", "/h/notes.txt"))
  assert.equal(nameOf({ path: "/h/notes.txt", real: "/h/other" }), "notes.txt")
})

test("a server from before files says so", async () => {
  const server = createServer((_, response) => response.writeHead(404, { "swarm-device-version": "4" }).end())
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const access = { server: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, token: "secret" }
  const file = { id: "f", name: "a.txt", contents: new Uint8Array(3) }
  try {
    await assert.rejects(sendFile(access, file, new AbortController().signal), /doesn't take files yet/)
  } finally {
    server.closeAllConnections()
    server.close()
  }
})
