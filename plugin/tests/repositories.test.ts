// What people type and paste to choose a repository, and what they read about those in the list. The web page uses the
// same code.

import assert from "node:assert/strict"
import { test } from "node:test"

import { branchIn, nameOf, typedAddress } from "../src/address.ts"
import { aboutListed, type Account, type Listed, NO_ANSWER, notesOf, usedAt } from "../src/repositories.ts"
import { Problem } from "../src/server.ts"
import { branchesFor, optionsFor } from "../src/start-with.ts"

const GARDEN = "https://github.com/alex/garden"

test("an address can be copied from anywhere", () => {
  for (const [typed, expected] of [
    [GARDEN, {}],
    [`  ${GARDEN}.git\n`, {}],
    [`${GARDEN}/`, {}],
    ["alex/garden", {}],
    ["github.com/alex/garden", {}],
    ["www.github.com/alex/garden", {}],
    ["http://github.com/alex/garden", {}],
    [`${GARDEN}?tab=readme-ov-file#install`, {}],
    ["https://alex:secret@github.com/alex/garden", {}],
    [`${GARDEN}/issues/12`, {}],
    [`${GARDEN}/tree`, {}],
    [`${GARDEN}/tree/main`, { within: "main" }],
    [`${GARDEN}/tree/topic/new%20one/src`, { within: "topic/new one/src" }],
    [`${GARDEN}/tree/refs/heads/topic/new`, { within: "topic/new" }],
    [`${GARDEN}/blob/main/src/a.ts#L10`, { within: "main/src/a.ts" }],
    [`${GARDEN}/tree/100%`, { within: "100%" }],
    [`${GARDEN}/pull/12/files`, { not: "pull request" }],
    [`${GARDEN}/pulls`, {}],
    [`${GARDEN}/commit/68f830c`, { not: "commit" }],
    [`${GARDEN}/tree/${"a1".repeat(20)}`, { not: "commit" }],
  ] as const)
    assert.deepEqual(typedAddress(typed), { address: GARDEN, ...expected }, typed)
  for (const [typed, address] of [
    ["git@github.com:alex/garden.git", `${GARDEN}.git`],
    ["ssh://git@git.example:2222/alex/garden.git", "https://git.example/alex/garden.git"],
    ["git.example/alex/garden", "https://git.example/alex/garden"],
    ["https://git.example/alex/garden/tree/main", "https://git.example/alex/garden/tree/main"],
  ] as const)
    assert.deepEqual(typedAddress(typed), { address }, typed)
  for (const [typed, problem] of [
    ["https://github.com/alex", "isn't complete"],
    ["http://git.example/alex/garden", "doesn't start with https://"],
    ["https://git.example/alex/garden?token=secret", "has a ? or #"],
    ["https://192.168.1.20/alex/garden", "has no public host name"],
    ["garden", "only works on this computer"],
    ["", "only works on this computer"],
  ] as const)
    assert.deepEqual(typedAddress(typed), { problem }, typed)
})

test("a branch with a slash in its name is found if anyone knows the names", () => {
  const names = ["main", "topic", "topic/new", "topic/new-one"]
  assert.equal(branchIn("topic/new/src/a.ts", names), "topic/new")
  assert.equal(branchIn("topic/newer", names), "topic")
  assert.equal(branchIn("other", names), undefined)
  assert.equal(nameOf("https://github.com/Alex/Garden.git/"), "alex/garden")
  assert.equal(nameOf("https://git.example/Alex/garden.git"), "git.example/Alex/garden")
})

const listed = (name: string, more: Partial<Listed> = {}): Listed => ({
  ...{ name, address: `https://github.com/${name}`, private: true, branch: "main", changedAt: null, usedAt: null, accounts: ["1"] },
  ...more,
})
const account = (id: string, name: string, more: Partial<Account> = {}): Account => ({
  ...{ id, account: name, allowed: true, problem: null, more: 0, refusing: { names: [], unnamed: 0 } },
  ...more,
})
const [work, own] = [account("1", "riley-work"), account("2", "riley-example")]

test("each repository says what people need to tell it from others", () => {
  assert.equal(aboutListed(listed("a/b"), [work]), "Private")
  assert.equal(aboutListed(listed("a/b", { private: false }), [work]), "")
  assert.equal(aboutListed(listed("a/b", { accounts: ["1", "2"] }), [work, own]), "Private · riley-work, riley-example")
  const off = { ...work, allowed: false }
  assert.equal(aboutListed(listed("a/b"), [off, own]), "Private · riley-work · Not turned on for this sandbox")
  assert.equal(aboutListed(listed("a/b", { accounts: ["1", "2"] }), [off, own]), "Private · riley-work, riley-example")
  assert.equal(aboutListed(listed("git.example/a/b", { private: null, accounts: [] }), [off, own]), "")
  const now = new Date(2026, 5, 10, 9).getTime()
  const at = (day: number, hour: number) => usedAt(new Date(2026, 5, day, hour).toISOString(), now)
  assert.deepEqual([at(10, 1), at(9, 23), at(8, 1), at(-19, 9)], ["Used today", "Used yesterday", "Used 2 days ago", "Used 29 days ago"])
  assert.equal(usedAt(null), undefined)
})

test("people read why repositories aren't in the list", () => {
  const titles = (...accounts: Account[]) => notesOf({ repositories: [], accounts }).map(({ title, helps }) => `${helps}: ${title}`)
  assert.deepEqual(titles(work, own), [])
  assert.deepEqual(titles(), ["connect: Connect GitHub to see your repositories"])
  const down = { problem: "unclear" as const }
  assert.deepEqual(titles({ ...work, ...down }, { ...own, ...down }), ["again: GitHub isn't answering, so your repositories aren't here"])
  // A line of OpenCode's list has room for about 80.
  assert.ok(`${NO_ANSWER.title} ${NO_ANSWER.about}`.length < 78)
  assert.deepEqual(titles({ ...work, ...down }, { ...own, problem: "signedOut" }), [
    "again: The repositories of riley-work aren't here",
    "connect: The login of riley-example ended",
  ])
  assert.deepEqual(titles({ ...work, more: 1_200, refusing: { names: ["greenhouse"], unnamed: 2 } }), [
    "organization: greenhouse wants you to sign in there first",
    "organization: 2 of your organizations want you to sign in there first",
    "again: About 1,200 more of riley-work aren't in this list",
  ])
})

test("typing finds a repository, or takes any address", () => {
  const here = { address: "https://github.com/alex/shop.git", branch: "sale" }
  const fixed = [
    { title: "This repository", value: { is: "here" as const }, description: "github.com/alex/shop.git" },
    { title: "An empty folder", value: { is: "empty" as const } },
  ]
  const names = ["greenhouse/tools", "alex/shop", "riley/seeds", "greenhouse/seeds", "greenhouse/seeds-old"]
  const list = { repositories: names.map((name) => listed(name)), accounts: [work] }
  const titles = (query: string, state = {}) => optionsFor(query, fixed, state, here).map(({ title }) => title)
  // Whatever is known meanwhile, the first ones never change.
  assert.deepEqual(titles(""), ["This repository", "An empty folder"])
  assert.deepEqual(titles("", { list }), ["This repository", "An empty folder", names[0], ...names.slice(2)])
  assert.deepEqual(titles("seeds", { list }), ["riley/seeds", "greenhouse/seeds", "greenhouse/seeds-old"])
  assert.deepEqual(titles("seeds green", { list }), ["greenhouse/seeds", "greenhouse/seeds-old"])
  assert.deepEqual(titles("shop", { list }), ["This repository"])
  // The beginning of a name isn't one to start from, unless nothing else fits.
  assert.deepEqual(titles("greenhouse/see", { list }), ["greenhouse/seeds", "greenhouse/seeds-old", "Use github.com/greenhouse/see"])
  assert.deepEqual(titles("greenhouse/seeds", { list }), ["greenhouse/seeds", "greenhouse/seeds-old"])
  assert.deepEqual(titles("https://github.com/Greenhouse/Seeds.git", { list }), ["greenhouse/seeds"])
  assert.deepEqual(titles("alex/garden", { list }), ["Use github.com/alex/garden"])
  assert.deepEqual(titles(`${GARDEN}/tree/main`, { list }), ["Use github.com/alex/garden"])
  for (const wrong of ["http://git.example/a", "../seeds", "./seeds", "~/seeds", "/srv/git/seeds.git", "C:\\seeds"])
    assert.deepEqual(titles(wrong, { list }), ["This address can't be used"], wrong)
  // Whatever form of an address someone pastes, they find what is there already.
  for (const name of ["alex/shop", "greenhouse/seeds"])
    for (const typed of [
      `https://github.com/${name}`,
      `https://github.com/${name}.git`,
      `https://github.com/${name}/`,
      `https://www.github.com/${name}`,
      `github.com/${name}`,
      `git@github.com:${name}.git`,
      `ssh://git@github.com/${name}.git`,
      `https://github.com/${name}/issues`,
    ])
      assert.equal(titles(typed, { list })[0], name === "alex/shop" ? "This repository" : name, typed)
  assert.deepEqual(titles(" git@github.com:greenhouse/seeds.git ", { list }), ["greenhouse/seeds"])
  // The one here only comes first if it's the one that they mean.
  const near = { address: "https://github.com/greenhouse/seeds-old", branch: "" }
  const beside = [{ title: "This repository", value: { is: "here" as const }, description: "github.com/greenhouse/seeds-old" }]
  for (const typed of ["greenhouse/seeds", "https://github.com/greenhouse/seeds"])
    assert.equal(optionsFor(typed, beside, { list }, near)[0]!.title, "greenhouse/seeds", typed)
  // Nobody has to know the list to type.
  const refused = (status: number) => ({ failed: new Problem("No", status) })
  assert.deepEqual(titles("", refused(403)), ["This repository", "An empty folder", "Approve this device again to see your repositories"])
  assert.deepEqual(titles("", refused(426))[2], "Your server needs an update to list your repositories")
  assert.deepEqual(titles("", refused(500))[2], "Your repositories couldn't be loaded")
  assert.deepEqual(titles("alex/garden", refused(403)), ["Use github.com/alex/garden"])
})

test("a branch can be one from the list or any other", () => {
  const known = { usual: "main", names: ["feature/new", "main", "maintenance"], more: false }
  const titles = (...of: Parameters<typeof branchesFor>) => branchesFor(...of).map(({ title }) => title)
  assert.deepEqual(titles("", true, "loading"), ["The repository's usual one"])
  assert.deepEqual(titles("", true, known), ["main", "feature/new", "maintenance"])
  assert.deepEqual(branchesFor("main", false, known)[0]!.value, { branch: "" })
  assert.deepEqual(titles("feature", false, known), ["feature/new", "Use the branch feature"])
  assert.deepEqual(titles("other", false, "unknown"), ["Use the branch other"])
  // Enter never takes one that only looks like it.
  const close = { usual: "develop", names: ["a/new-thing", "dev", "develop", "new"], more: false }
  assert.deepEqual(titles("dev", false, close), ["dev", "develop"])
  assert.deepEqual(titles("new", false, close), ["new", "a/new-thing"])
  assert.deepEqual(titles("a b", false, known), [])
  // From an address, where nobody knew which part of it is the branch.
  assert.deepEqual(titles("topic/src", true, known), ["Use the branch topic/src", "main", "feature/new", "maintenance"])
})
