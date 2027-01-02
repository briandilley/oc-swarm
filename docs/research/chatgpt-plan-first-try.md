# First try with a real ChatGPT plan

All tests use a stand-in for OpenAI, written from
[its documentation](https://developers.openai.com/siwc/token-sharing-open-source). Read OpenAI's
rules first, which `/swarm-chatgpt` shows, and
[ADR 0033](../adr/0033-chatgpt-plans-are-each-persons-own-decision.md).

On 2026-12-27, somebody used a real plan for the first time, with OpenCode 2.6.7 on macOS and the
server at `7eb9e7b`. Signing in worked, the account's models appeared, and an agent answered several
times and used tools, there those of a shared browser. The other lines haven't been tried with a
real plan. Whoever tries one should write down what happened.

On 2027-01-01, at about 18:30, the same account was used for another computer, on the web page with Safari on an iPhone,
with 0.1.0-beta.21. The address arrived whole, with `code`, `scope`, `state`, `iss` and `client_id`,
less than two minutes after allowing it. That didn't sign them in, and that version didn't say why. Left over are a refusal by OpenAI's
token address, an answer without a login, and one with an ID token that isn't right. Since then, each of
them has its own words.

Never copy a link, an address from the browser or a login into an issue. The agent daemon's
messages have none of them.

| Try | What should happen | If we were wrong |
| --- | --- | --- |
| Sign in with a browser on the same computer | OpenAI's page names "OpenCode Swarm" and asks to use the plan. The browser then says to go back to OpenCode, which shows the account. | OpenAI's page shows an error, or OpenCode says that OpenAI refused it or that something was missing. Write down these words, with the code in brackets. |
| Sign in over SSH, with the link opened on a phone | The phone can't open the last page. Its address starts with `http://127.0.0.1`, and pasting that works. | The phone hides or shortens the address, or searches for it. |
| Sign in on the web page, with an iPhone and with an Android phone | The page shows how to copy the address there, and pasting it works. | The words don't fit what the phone shows. They are in `web/src/pages/copying.ts`. |
| Leave out the end of the address when pasting | It says that the end is missing, or that OpenAI didn't accept it, and works with a new address. | The next try fails too. |
| Sign in, but don't allow to use the plan | It says so, and OpenAI asks again the next time. | It counts as signed in, or OpenAI never asks again. |
| Sign out of the swarm and in again with the same account | It works. Look whether **Login connections** in ChatGPT then has one "OpenCode Swarm" or two. | Old entries stay there, and people can't tell them apart. |
| Add the same account twice, under two names | OpenCode says that you already have it, and keeps one. | Both stay, because OpenAI issued another client ID. One may then end the other. |
| Add two accounts, and use both at once | Each session uses its own. ChatGPT shows the usage at the right account. | Usage appears at the other account. Stop then, and report it. |
| Sign in to one account on two computers | It says that both are the same, and sessions on both work. Look how many "OpenCode Swarm" **Login connections** then has. | It asks whether it is the same account although both are online, or says that it is another one. Signing in on one may also end the other. |
| Sign out on one of them | Sessions on the other go on. | The other login has ended too. |
| Send a prompt that reads and changes files | The agent answers and uses its tools. | "OpenAI refused this request, because ChatGPT plans don't support something in it", with the name of the field. |
| Look at the models | They are those that the account has in ChatGPT. | Some are missing, or fail when they are used. |
| Work on until a request is longer than 512 KB | Nothing special. From there on, requests are compressed with zstd. | Every prompt of that session fails with status 400 or 415, while new sessions work. OpenAI then doesn't take compressed requests from plans. |
| Work on until a request is longer than about 1 MB | Nothing special. OpenCode's source says that OpenAI refuses that without compression, but OpenAI doesn't document it. | Status 413 or a closed connection. If it also comes far below 1 MB, 512 KB is too late to begin. |
| Keep a session for more than an hour | The login is renewed, and nobody notices. | "Your ChatGPT login on this machine has ended" after about an hour. |
| Reach a limit, if that happens anyway | The session says so and waits. After the limit, a prompt works and the notice goes away. | OpenAI's own words appear, or the session tries again and again. Note the `code` of the error. |
| Sign out on the page **AI connections** | The account goes away, also under **Login connections** in ChatGPT. | The page says that OpenAI didn't confirm it, although it can be reached. |
| End the login in ChatGPT instead | The next prompt says that the login has ended. | The session goes on for up to an hour, or says something else. |

Don't use up a plan on purpose for the line about limits, and don't go on with another account
when one is at its limit. OpenAI's terms forbid that.
