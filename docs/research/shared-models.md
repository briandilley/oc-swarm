# Sharing self-hosted models

27 December 2026 · OpenCode 2.6.7 · vLLM 0.36.0 · Ollama 0.40.26 · llama.cpp's current server
· [Requirements](../requirements.md)

What had to be known before building "Shared local models". "Tried" means that it ran here.
Everything else comes from documentation or code, and says so. No trial used a real AI service.

**In short**

- OpenCode speaks three of the four protocols with what it contains. Ollama's own API needs
  about 70 lines of ours, through a public hook.
- One provider, "Shared local models", can hold models of all four protocols. Its models come
  and go while OpenCode runs.
- Neither the token nor the model server's address has to be in OpenCode's settings, and other
  plugins don't see them in its hooks.
- Passing requests on unread isn't safe. Model servers fetch pictures from any address in a
  request, and Ollama may read another model's name than we do.
- The local address in a sandbox can use the connection that `git` logins use. It needs neither
  the proxy nor a network.

## Protocols

Tried with a stand-in for all four, in a container that only had loopback. Each time, the model
asked for a shell command, OpenCode ran it, and the model's streamed answer appeared.

| Protocol | `package` of the model | `opencode run` | Our daemon's SDK |
| --- | --- | --- | --- |
| Chat Completions | `@opencode/ai/providers/openai-compatible` | works | works |
| Anthropic Messages | `@opencode/ai/providers/anthropic-compatible` | works | works |
| OpenAI Responses | `@opencode/ai/providers/openai-compatible/responses` | works | works |
| Ollama's own | `aisdk:oc-swarm-ollama`, ours | works | works |

OpenCode has a provider for Ollama, but it only finds models with `/api/tags` and `/api/show`,
and then uses Chat Completions. Nothing in 2.6.7 calls `/api/chat`. The hook
`aisdk.hook("sdk")` lets a plugin bring its own model class for a package name. Ours translates
between that class and Ollama's lines of JSON. It has to be in the plugin and in the daemon.
The swarm's server translates nothing.

## Models in OpenCode

Tried with plain OpenCode and a plugin that has a server part:

- `ctx.provider.transform` adds the provider, each model with its own `package`. After
  `ctx.provider.reload()`, removed models were gone within two seconds. Using one said
  `Model unavailable`.
- The hook `http.request` can answer a request itself by setting `event.response`. So OpenCode
  only knows `https://models.swarm.invalid` and a placeholder as the key, and the hook sends the
  request to the swarm's server.
- A project's `opencode.json` that sets another `baseURL` for this provider changed nothing,
  because the hook doesn't use the address in the request.
- Another plugin, listed before or after ours or placed in the project, saw the placeholder and
  the made-up address in `http.request`, `http.response` and the list of providers. It never saw
  where the request really went.

Any plugin runs as the person, though. It can read the file with the device's token, as any
program of theirs can. A project's settings alone can't.

Our plugin only has a `./tui` part today, which is listed in `cli.json`. A plugin that was only
listed there added no models. According to OpenCode's documentation, a package with both parts
belongs in `opencode.json`, and its `./tui` part then loads by itself. So everyone has to move one
line. Whether listing it in both files loads it twice wasn't tried.

## Errors, waiting and stopping in OpenCode

All tried, except where noted.

| Case | What happens |
| --- | --- |
| Error 503 | OpenCode tries again, and was at its seventh attempt after 40 seconds. The code allows ten repeats. |
| Error 503, and our `retry` hook says no | The session ends at once with the message from the answer. |
| Error 403 | Ends at once with the message. |
| Connection breaks in the middle | The text so far stays. OpenCode would repeat the request, unless our hook says no. |
| No headers for longer than `headerTimeout` | `Timed out waiting for response headers`. The default is 300 seconds (code). `false` turns it off. |
| Session stopped | The connection to the stand-in closed within 50 ms in `opencode run`, and within 8 ms in the SDK. |

A new session sends two requests about 2 ms apart: the prompt and one for a title. Both take a
place at the model server.

## What model servers say

| | vLLM (code) | Ollama (tried) | llama.cpp (tried) |
| --- | --- | --- | --- |
| Models | `GET /v1/models` | `GET /api/tags` | `GET /v1/models` |
| Context in use | `max_model_len` there | not in the list, see below | `meta.n_ctx` there, for one request |
| Tools | doesn't say. Needs `--enable-auto-tool-choice` and a parser | `capabilities` has `tools` | `chat_template_caps` in `/props` (documentation) |
| Pictures | doesn't say | `capabilities` has `vision` | `architecture.input_modalities` |
| Protocols | all but Ollama's | all four | all but Ollama's |
| Prompt too long | not tried | **cut off without an error** | error 400 that OpenCode understands |
| Unknown model name | not tried | error 404 | ignored if it has only one model |

**Ollama's context is a trap.** `/api/show` said 8,192, which is the most that the model can have.
Ollama's documentation says that it uses 4,096 on computers with less than 24 GB of graphics
memory. A prompt of about 30,000 words got an ordinary answer, with 2,050 tokens counted. An
agent would forget its task without anyone noticing. Ollama's own API has `num_ctx` and
`truncate: false` for each request (code, not tried), and the others don't. So our model class can
ask for exactly the published context, and for an error instead of a cut.

Ollama recommends at least 64,000 tokens for coding tools. Ollama also lists models that run at
ollama.com, marked with `remote_host`. Those aren't local, and the page has to say so.

The model was `smollm2:135m`, which can't use tools, so tools with a real model are still
untested. Ollama refused requests with tools on all four paths, each in that protocol's own form, and
answered Chat Completions and `/api/chat` without tools. All three protocols of llama.cpp streamed a
real answer. The first bytes came after
about 3 ms, before the first word. When a request was dropped, llama.cpp's place was free half a
second later.

**Downloads:** Ollama's archive twice (1.76 GB each, because of a mistake in the script), the model
(271 MB) and llama.cpp's image twice (886 MB each, as Docker counts it). Containers, volume and
image are gone again.

## What a request may contain

"Unchanged" can't mean "unread". The server has to read each request and refuse some:

- **Addresses of pictures, sound, video and files.** vLLM fetches them from anywhere unless it was
  started with `--allowed-media-domains`, and its documentation warns of this. llama.cpp fetches
  public ones, and with one setting private ones too. A sandbox without network could reach the
  home network that way. Only `data:` may pass. OpenCode sends pictures like that anyway.
- **A second model name.** With `{"model": "a", "Model": "b"}`, Ollama used `b`. It also used the
  last of two `model` fields. Someone could so use a model that nobody published. Requests with
  more than one such name, in any spelling, have to be refused.
- **Tools that the model server runs itself**, such as web search or MCP servers by address. Only
  tools that the program itself runs may pass.
- **`previous_response_id`**, which refers to an answer that may be someone else's.
- **`keep_alive`, and a `num_ctx` above the published context.** Either could fill the graphics
  memory for everyone.

Only these paths are needed, each with `POST`: `/v1/chat/completions`, `/v1/messages`,
`/v1/responses` and `/api/chat`. The lists use `GET /v1/models`, `GET /api/tags`, `POST /api/show`
and `GET /props`, and only the server itself asks for them. Ollama and vLLM have paths on the same port that delete
or load models, or put the server to sleep. vLLM's key doesn't protect all of its paths.

## From a sandbox

From the code of the helper and the worker, also of the normal network's branch (#54). Not tried,
because nothing listens there yet.

`git` logins already go this way: a program talks to the helper, the helper opens a stream to the
worker, and the worker opens one to the server. The worker writes the sandbox's ID first. It takes
that from the connection, which belongs to one sandbox, so nothing inside can claim another. The
server then looks up the owner, and that the sandbox is on this host.

Models can use the same way, with a name of their own next to `logins.swarm`, and a port on
`127.0.0.1` in the sandbox:

| Sandbox | Why it works |
| --- | --- |
| Without network, or with the proxy | Loopback exists in every sandbox, and `NO_PROXY` has it |
| Normal network (#54), container | Its loopback is its own, and the helper runs there too |
| Virtual machine | The helper runs inside and has one connection to the worker, whatever the network |

With #54, the proxy no longer runs in sandboxes with the normal network, but logins do. The port for
models has to start like the logins, not along with the proxy.

Another program in the sandbox could take the port first. It would only see requests of its own
sandbox, as with the proxy's port today.

Two limits don't fit. A sandbox may ask the server 4 things at once, and a host 128. Those are
meant for logins that take a moment. An answer can take minutes, so models need places of their own,
or `git` would wait for them.

Agent daemons have the same connection, but may only reach sandboxes by name and approved
addresses. They need the new name too. Their placeholder never becomes a real key.

## From a host's own loopback

The server already opens streams to a host and speaks HTTP over them with agent daemons. The first
message says which sandbox it wants (`OpenSandbox`). A second kind of first message can name a model
server instead. ADR 0013's flow control then applies unchanged: 256 KB for each stream until
someone reads, and closing a stream ends its request.

One thing is new: until now, not even the server could reach a service on a host's loopback. If it
only sent an address and bytes, whoever takes over the server could use every such service on every
host. So the worker should read the beginning of each request itself, and let only the paths
above pass, one request for each stream. It has code for reading that already, in the proxy.

Never allowed, from anywhere: link-local addresses, including `169.254.169.254` and the other places
where rented servers get credentials, `0.0.0.0/8`, multicast and broadcast. In addition:

- **From a host:** containers on Docker's own networks. #54 has the check for that. A published port
  on the host's address works.
- **From the server:** loopback, which is the server's own container, its own addresses, and
  the networks that its containers share, where its database is.

Names have to be looked up for each connection, and the address that was checked is the one to
connect to. The proxy and the check of AI keys do it like that.

## Time limits and slow readers

- Node's `fetch` gives up after 300 seconds without headers or without new data (documentation), and
  so could anything between. OpenCode's own limits are 300 and 900 seconds.
- Someone may wait in line for longer, and a large model may take minutes to load. So our server
  should answer the plugin and the daemon at once, in a frame of its own: a line every 15 seconds
  while it waits, then the status and headers, then the body unchanged. Our hook makes an ordinary
  answer of it. In the trial, OpenCode waited without trouble while comments came in.
- Programs in a sandbox get no such frame, because they expect the plain protocol. They wait
  without headers for as long as they want.
- Nothing has to be stored to pass an answer on. If the reader is slow, the next part isn't read,
  and the model server waits too. But then that reader keeps a place. Someone who takes nothing
  for a minute should lose it.
- Requests have to be read completely before they wait, to check them. That needs a limit for each
  one (32 MB) and for all together (256 MB).
