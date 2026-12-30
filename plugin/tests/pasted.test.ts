// What people paste after they signed in at OpenAI, and what they read if it's wrong.

import assert from "node:assert/strict"
import { test } from "node:test"

import { MISTAKES, readPasted } from "../src/pasted.ts"

const STATE = "s".repeat(43)
const QUERY = `?state=${STATE}&code=ac_123.456&scope=openid+profile&client_id=oaiapp_123`
const WHOLE = `http://127.0.0.1:51234/auth/callback${QUERY}`
const OUR_PAGE = "swarm.example.com:8080"

test("the address is found however it was copied", () => {
  const ways: Record<string, string> = {
    "all of it": WHOLE,
    "without its start": WHOLE.replace("http://", ""),
    "with https": WHOLE.replace("http", "https"),
    "in capital letters": WHOLE.replace("http", "HTTP"),
    "with spaces around it": `  ${WHOLE}\n`,
    "with line breaks in it": WHOLE.replace(/(.{40})/g, "$1\r\n  "),
    "with a break that nobody sees": WHOLE.replace("&code", "\u200b&code"),
    "in quotes": `"${WHOLE}"`,
    "in other quotes": `“${WHOLE}”`,
    "in brackets": `<${WHOLE}>`,
    "with spaces in it": WHOLE.replaceAll("&", " &"),
    "with a signature below": `${WHOLE}\nSent from my iPhone`,
    "with a paragraph below": `${WHOLE}\n\nThanks`,
    "with words behind it": `${WHOLE} is what I got`,
    "broken and with other text": `Look:\n${WHOLE.replace(/(.{40})/g, "$1\n")}\n\nSent from my iPhone`,
    "after other text": `Here it is: ${WHOLE}`,
    twice: `${WHOLE}${WHOLE}`,
    "twice without its start": `${WHOLE}${WHOLE.replace("http://", "")}`,
    "once with only its start": `http://127.0.0.1\n${WHOLE}`,
  }
  for (const [how, text] of Object.entries(ways)) assert.deepEqual(readPasted(text, OUR_PAGE), { address: WHOLE }, how)
  // The daemon says what this means.
  const declined = `http://127.0.0.1:51234/auth/callback?error=access_denied&state=${STATE}`
  assert.deepEqual(readPasted(declined), { address: declined })
})

test("each mistake says what to do", () => {
  const encoded = encodeURIComponent(WHOLE)
  const wrong: [keyof typeof MISTAKES, string][] = [
    ["nothing", ""],
    ["nothing", " \n"],
    ["onlyStart", "127.0.0.1"],
    ["onlyStart", "http://127.0.0.1/"],
    ["onlyStart", "http://127.0.0.1:51234"],
    ["onlyStart", "http://127.0.0.1:51234/auth/callback"],
    ["onlyStart", "http://127.0.0.1:51234/auth/callback?"],
    ["noEnd", `http://127.0.0.1:51234/auth/callback?state=${STATE}`],
    ["noEnd", `http://127.0.0.1:51234/auth/callback?state=${STATE.slice(5)}`],
    ["noEnd", `http://127.0.0.1:51234/auth/callback?code=1&state=${STATE.slice(5)}`],
    ["openAI", `https://auth.openai.com/api/accounts/authorize?redirect_uri=${encoded}`],
    ["openAI", "https://chatgpt.com/"],
    ["ourPage", `http://${OUR_PAGE}/ai`],
    ["openAI", "https://chatgpt.com/ is where I was"],
    ["search", `https://www.google.com/search?q=${encoded}`],
    ["onlyPart", QUERY],
    ["onlyPart", "ac_123.456-789_0123456789"],
    ["another", "hello"],
    ["another", "https://example.com/"],
    ["another", "https://openai.com.evil.example/"],
    ["another", "http://localhost:51234/auth/callback"],
    ["another", `http://127.0.0.1:51234/callback${QUERY}`],
    ["another", `http://127.0.0.10:51234/auth/callback${QUERY}`],
    ["another", encoded],
  ]
  for (const [mistake, text] of wrong) assert.deepEqual(readPasted(text, OUR_PAGE), { problem: MISTAKES[mistake] }, text)
})
