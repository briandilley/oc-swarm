// How people read which of their machines share a computer.

import assert from "node:assert/strict"
import { test } from "node:test"

import { computersOf, inList } from "../src/computers.ts"

test("machines on one computer are together, in the order of the first ones", () => {
  const machines = [
    { id: "1", name: "Build box", computer: "1" },
    { id: "2", name: "Mac mini", computer: "2" },
    { id: "3", name: "Linux tower", computer: "1" },
  ]
  const computers = computersOf(machines)
  assert.deepEqual(computers.map(({ name }) => name), ["Build box and Linux tower", "Mac mini"])
  assert.deepEqual(computers[0]!.machines, [machines[0], machines[2]])
  // An older server doesn't say it, so each could be on a computer of its own.
  assert.equal(computersOf(machines.map(({ id, name }) => ({ id, name }))).length, 3)
})

test("a long list of machines only names two", () => {
  assert.equal(inList([]), "")
  assert.equal(inList(["A"]), "A")
  assert.equal(inList(["A", "B"]), "A and B")
  assert.equal(inList(["A", "B", "C"]), "A, B and C")
  assert.equal(inList(["A", "B", "C", "D"]), "A, B and 2 more")
})
