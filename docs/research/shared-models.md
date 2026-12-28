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
- OpenCode gives up after 300 seconds unless the provider says otherwise, also while a hook works.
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

Our plugin only has a `./tui` part today, which is listed in `cli.json`. Its server part would never
load from there, without any error. Listed only in `opencode.json`, both parts loaded. Listed in both
files, each part loaded once, and each command was there once. #72 moves it.

## Errors, waiting and stopping in OpenCode

All tried, except where noted.

| Case | What happens |
| --- | --- |
| Error 503 | OpenCode tries again, and was at its seventh attempt after 40 seconds. The code allows ten repeats. |
| Error 503, and our `retry` hook says no | The session ends at once with the message from the answer. |
| Error 403 | Ends at once with the message. |
| Connection breaks in the middle | The text so far stays. OpenCode would repeat the request, unless our hook says no. |
| No headers for longer than `headerTimeout` | `Timed out waiting for response headers`, by default after 300 seconds. |
| Session stopped in the middle of an answer | The connection to the stand-in closed within 50 ms in `opencode run`, and within 8 ms in the SDK. |

A new session sends two requests about 2 ms apart: the prompt and one for a title. Both take a
place at the model server.

## What model servers say

| | vLLM (tried) | Ollama (tried) | llama.cpp (tried) |
| --- | --- | --- | --- |
| Models | `GET /v1/models` | `GET /api/tags` | `GET /v1/models` |
| Context in use | `max_model_len` there | not in the list, see below | `meta.n_ctx` there, for one request |
| Tools | doesn't say. Needs `--enable-auto-tool-choice` and a parser | `capabilities` has `tools` | `chat_template_caps` in `/props` (documentation) |
| Pictures | doesn't say | `capabilities` has `vision` | `architecture.input_modalities` |
| Protocols | all but Ollama's | all four | all but Ollama's |
| Prompt too long | error 400 that OpenCode understands | **cut off without an error** | error 400 that OpenCode understands |
| Unknown model name | error 404 | error 404 | ignored if it has only one model |

### vLLM

Tried with version 0.36.0 for processors and `Qwen2.5-0.5B-Instruct`, without a graphics card:

- Tool calls worked in Chat Completions, Messages and Responses, with the parser `hermes`. It has none of
  Ollama's own paths.
- A second field `Model` was ignored, but the last of two `model` fields counted.
- A prompt that was too long got "This model's maximum context length is 8192 tokens…" in all three protocols.
  OpenCode's own check takes that as a conversation to shorten.
- When someone left in the middle of an answer, their place was free 1.5 seconds later.

### Ollama's context

`/api/show` says how much a model can have at most. Ollama uses less, by default 4,096 on computers with
less than 24 GB of graphics memory (documentation), and cuts what doesn't fit. A prompt of about 30,000
words got an ordinary answer, with 2,050 tokens counted. An agent would forget its task without
anyone noticing. `serving_context_length` in `/api/show` has the real number, but only if
`OLLAMA_CONTEXT_LENGTH` is set.

Tried with `qwen3:1.7b`, which can use tools:

| Request | What happens |
| --- | --- |
| Own API, too long | cut: 12,017 tokens became 4,098, status 200 |
| Own API, too long, `truncate: false` | status 400 at once: `request (12017 tokens) exceeds the available context size (8192 tokens), try increasing it` |
| Chat Completions, too long, with or without `truncate: false` | cut to 2,050, status 200 |
| Own API, the answer gets longer than the context, `shift: false` | ends there, with `done_reason: length` |
| `num_ctx` other than the loaded one | the model loads again |

**Loading again** took about 5 seconds each time, for a model of 1.4 GB that was in memory as a file. Large
models take far longer. It happens on every change, in both directions: with Ollama's default of 4,096,
taking turns between the own API with 16,384 and Chat Completions loaded the model each time. A request with
another `num_ctx` also waited until the running answer had ended. With `OLLAMA_CONTEXT_LENGTH=16384`, both
protocols used the same loaded model, and nothing loaded again.

So everyone has to use one context for a model, and that is the published one. The page should suggest
setting `OLLAMA_CONTEXT_LENGTH` to the same number, and Ollama's own API.

Two requests with the same context also ran one after the other: Ollama only works on one at a time unless it
is told otherwise. The number of requests at once on our page has to fit that.

Ollama recommends at least 64,000 tokens for coding tools. Ollama also lists models that run at
ollama.com, marked with `remote_host`. Those aren't local, and the page has to say so.

**Too long in OpenCode:** with `truncate: false`, a real conversation that outgrew the context got error 400 from
Ollama, but with other words than in the table: "the prompt is longer than the context length currently available to the
model". OpenCode's check doesn't know those, so the session ended with that error, and nothing was shortened. Our model class has
to turn it into words that OpenCode knows.

**A real tool call:** with `qwen3:1.7b`, `opencode run` ran a shell command through Ollama's own API and our
model class, and told what it printed, in two of two tries. So did Chat Completions. It took three to twelve minutes each, because the first
prompt has about 21 KB and this ran without a graphics card.

**Through the swarm's server:** version 0.40.26 with `qwen3:0.6b` and `OLLAMA_CONTEXT_LENGTH=8192`, in a container
without a way out and without a graphics card. All requests went through the server as a device sends them.

| | Messages | Responses | Own API |
| --- | --- | --- | --- |
| An ordinary answer, streamed | works | works | works |
| A tool is offered | called | called | accepted, but this model answered with text |
| The next step, with the tool's result | works | works | not tried |
| 16,011 tokens | **cut to 4,098, status 200** | status 400 | status 400 with `truncate: false` |

- Messages took everything that Claude Code sends: `context_management`, `output_config`, `thinking`, `metadata`, and
  messages with the role `system` in the middle. We copied the shape of its requests, and didn't run Claude Code.
- Both errors say "exceeds the available context size", which OpenCode understands.
- So with Messages, as with Chat Completions, an agent would forget its task without anyone noticing, and long before the
  context is full. The own API is the better choice for OpenCode. For Claude Code there is only Messages.
- The model loaded once for all three protocols.

The first trial used `smollm2:135m`, which can't use tools. Ollama refused requests with tools on all
four paths, each in that protocol's own form, and answered Chat Completions and `/api/chat` without
tools. All three protocols of llama.cpp streamed a real answer. The first bytes came after about
3 ms, before the first word. When a request was dropped, llama.cpp's place was free half a
second later.

**Downloads:** in the first round, Ollama's archive twice (1.76 GB each, because of a mistake in the
script), a model (271 MB) and llama.cpp's image twice (886 MB each, as Docker counts it). In the second
round, each thing once: Ollama's archive (1.76 GB), `qwen3:1.7b` (1.36 GB), `Qwen2.5-0.5B-Instruct`
(1.0 GB) and vLLM's image for processors (1.84 GB, 5.77 GB unpacked). For the trial through the server,
Ollama's archive again, of which 90 MB were kept, and `qwen3:0.6b` (0.5 GB). Everything was removed.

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
- **`keep_alive`, and any `num_ctx` other than the published context.** The first could keep the graphics
  memory full, the second makes the model load again for everyone.

### What OpenCode and Claude Code really send

Both ran in a container without network, against a stand-in that asked for tools, a picture and a
PDF, went on with the same session and shortened it. All 36 of their ordinary requests pass our
checks: OpenCode 2.6.7 with all three protocols, and Claude Code 2.1.301 with Messages.

- **Claude Code's web search is refused.** It asks the model server to run `web_search_20250305`, in a
  request of its own. The rest of the session goes on.
- Claude Code sends `context_management`, `output_config`, `thinking` and `metadata`, and has
  messages with the role `system` in the middle. Whether a model server takes those depends on it.
  Ollama does. We haven't tried vLLM.
- Claude Code didn't use `/v1/messages/count_tokens`, so there is no such path.
- OpenCode sends pictures and PDFs inside the request in all three protocols, also in the results of
  tools.
- Pictures in JPEG begin with `/9j/` in base64, and some sound begins with `//`. So a slash at the
  beginning doesn't mean a path.

For Ollama's own API, a request needs `num_ctx` with the published context. Without it, Ollama would use
its own default, and load the model again for that too.

Only these paths are needed, each with `POST`: `/v1/chat/completions`, `/v1/messages`,
`/v1/responses` and `/api/chat`. The lists use `GET /v1/models`, `GET /api/tags`, `POST /api/show`
and `GET /props`, and only the server itself asks for them. Ollama and vLLM have paths on the same port that delete
or load models, or put the server to sleep. vLLM's key doesn't protect all of its paths.

## From a sandbox

Built and tested with containers and virtual machines. The port is 3129.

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

A sandbox may ask the server for 4 logins at once, and a host for 128. Those take a moment, but an
answer of a model can take minutes. So models have places of their own: 16 for each sandbox and 128
for each host. When they are taken, a program hears that at once, because waiting would use up
the connections that `git` needs too.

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
above pass, one request for each stream.

Built like that in `crates/worker/src/models.rs`, with hyper for reading the request and a new request
for the model server. An administrator lists the addresses on the host's page, and
[ADR 0039](../adr/0039-model-requests-go-through-the-server.md#model-servers-that-only-a-host-reaches)
says why that list is on the server.

Never allowed, from anywhere: link-local addresses, including `169.254.169.254` and the other places
where rented servers get credentials, `0.0.0.0/8`, multicast and broadcast. In addition:

- **From a host:** containers on Docker's own networks. #54 has the check for that. A published port
  on the host's address works.
- **From the server:** loopback, which is the server's own container, its own addresses, and
  the networks that its containers share, where its database is.

Names have to be looked up for each connection, and the address that was checked is the one to
connect to. The proxy and the check of AI keys do it like that.

## Long waits

Someone may wait in line for longer than 300 seconds, and a large model may take minutes to load. Tried
with waits of 330 and 420 seconds:

- OpenCode's limit of 300 seconds until the headers also counts while our hook works. `headerTimeout: false`
  only counts at the provider. At a model, OpenCode ignores it without saying so.
- Node's `fetch`, which the daemon uses, gave up after 300 seconds by itself. OpenCode's own `fetch`, in Bun,
  did so after 360, unless it's called with `timeout: false`, which only Bun knows.
- So our server should answer the plugin and the daemon at once, in a frame of its own: a line every 15
  seconds while it waits, then the status and headers, then the body unchanged. Our hook makes an ordinary
  answer of it, also of an error. With the frame and the provider's setting, `opencode run` waited for 420 seconds
  and the SDK for 330, and then showed the answer.
- **Stopping while waiting** only reaches our request if the hook is written in the Effect form of OpenCode's
  plugin API, which tells it. Then the request ended within 11 ms in `opencode run` and 4 ms in the SDK. In the
  form with promises, it stayed open, and would have kept its place in line. Our plugin uses that form. It ends
  the request itself when OpenCode reports `session.execution.interrupted`, which took between 10 and 75 ms. With a
  model class of our own, OpenCode doesn't end a running answer either, so the event does that too.
- OpenCode doesn't end the request for the title when a session is stopped, in either form.
- Programs in a sandbox get no such frame, because they expect the plain protocol. They wait
  without headers for as long as they want.

## Slow readers

- Nothing has to be stored to pass an answer on. If the reader is slow, the next part isn't read,
  and the model server waits too. But then that reader keeps a place. Someone who takes nothing
  for a minute should lose it.
- Requests have to be read completely before they wait, to check them. That needs a limit for each
  one (32 MB) and for all together (256 MB).

## The design

Agreed on 27 December 2026. What the ticket says under "Agreed" counts wherever this seems to say
something else. The third slice needs #72.

### Tables

| Table | What it has |
| --- | --- |
| `model_servers` | Who added it, name, address, encrypted key, the host it is reached from (empty for the swarm server), and how many requests it handles at once |
| `shared_models` | Its server, the name there, the name that people see, protocol, context, longest answer, tools, pictures, whether it is published, and an own lower number of requests at once |
| `model_grants` | A model, and a person, a group or everyone. A view combines them, like `runners` does for machines |
| `model_limits` | For one person and one model, requests at once and per minute. Empty at first |
| `users.may_add_models` | Whether an administrator lets this person add model servers |
| `ai_connections` | One of the kind `shared` for each person, without an address or a key. A session that uses it has the shared model's ID as its model |
| `known_models` | What each person knows a model by that they chose, for when they lose it |
| `host_model_addresses` | Which model servers a host reaches |

The line of waiting requests isn't in the database, because requests end with the server anyway.

### Messages

- **Server to host:** `OpenModel` with the address, next to `OpenSandbox`. A host whose worker is older
  gets none, and the page says that it needs an update.
- **Sandbox or agent daemon to server:** the name `models.swarm`, next to `logins.swarm`. It has places
  of its own, for each sandbox and for each host, so `git` never waits for a model.
- **Plugin or daemon to server:** the server answers at once with the frame described above. The
  request says which session it belongs to and whether it is for a title. The daemon uses the Effect
  form of the hook, and the plugin ends requests by itself. Both have `headerTimeout: false` at the provider,
  see "Long waits".
- **Programs in a sandbox:** the plain protocol, at a port on `127.0.0.1` that is the same everywhere.
  `SWARM_MODELS_URL` has the address. Nothing sets `ANTHROPIC_BASE_URL` or similar, because that would
  redirect someone's own tools. `GET /v1/models` and `GET /api/tags` list what the owner may use, and
  the server answers those itself.

### Which requests are refused

Those under "What a request may contain", with status 400 and the protocol's own form of an error.
The text names the part and says what to do, for example: "OpenCode Swarm doesn't pass on
`messages[2].content[1].image_url`, because the model server would fetch it from its own network. Send
the picture itself as a `data:` address."

| Protocol | Form of an error |
| --- | --- |
| Chat Completions, Responses | `{"error": {"message", "type": "invalid_request_error", "param", "code"}}` |
| Anthropic Messages | `{"type": "error", "error": {"type": "invalid_request_error", "message"}}` |
| Ollama's own | `{"error": "..."}` |

A model that isn't there and one that the person may not use give the same error 404. Too many
waiting requests give 429, and a model server that doesn't answer gives 503. Errors of the model server
pass without its key and address. The text about a prompt that is too long stays, because OpenCode
needs it to shorten the conversation.

If two servers have a model with the same name, the second needs another name for people. Only then
does the server change something in a request: the value of `model`.

### Taking turns

- Each model server has one line. A free place goes to the person whose last turn is the longest ago,
  among those with a request that the model's own number and their own limits allow. Someone new comes
  first. Within one person, the oldest request goes first.
- One person may use every place while nobody else waits.
- **A title doesn't cost a turn.** A new session asks for its title right after its prompt. The
  prompt's turn also covers one title of the same session, once. It gets the next place that is free,
  at the latest when that prompt's answer has ended, and doesn't count as its owner's last turn. So
  the next step of the agent waits no longer than without a title. If the prompt's request leaves the
  line, its title goes too, because OpenCode doesn't end that by itself. A title may only take 30
  seconds at the model, so that nobody gains much by calling everything a title. This only holds for the plugin
  and the daemon. Requests from sandboxes can't say it.
- Someone over their own limits waits in line, and everyone else goes ahead of them. A person can
  have 32 requests waiting, and more are refused.
- A place is free again when the answer ends, whoever asked leaves, or takes nothing for a minute.
- After a restart of the server, running requests end and their sessions pause. Requests that were
  still waiting can be sent again by the plugin and the daemon, because nothing had happened yet.
- Of #31, only the words and how it looks fit. Its line is for sandboxes, is in the database, and
  counts something else.

### What the server and the worker refuse to reach

Both check for themselves, at each connection, and connect to the very address that they checked.
Both add a header that says "from the swarm to a model server", and the swarm's own server refuses
everything with it. That also catches the swarm behind another name or a reverse proxy, and stops
circles.

- **The worker** checks the address, reads the beginning of the request, lets only the known paths
  pass, and one request for each stream. Besides Docker's containers and the addresses above, it
  refuses the swarm's own services on that host: the server that it is connected to, and
  whatever the swarm opens there, such as previews.
- **The server** does the same for its own computer: loopback, its own addresses and ports, and its
  database.
- `http` only works to private addresses, and the page warns that prompts and the key travel
  unencrypted. Public addresses need `https`. The page says that this isn't meant for sharing a
  personal key of an AI service.

### What people see

- **Page "Shared models":** the servers with what they offer, a form for models entered by hand,
  publishing, who may use a model, and limits for people. It warns if a context is below 64,000
  tokens, if an address is unencrypted, and if a model really runs at ollama.com. For Ollama it
  suggests Ollama's own API.
- **On a host's page:** "Model servers that this host reaches", with the addresses and the published
  models that need them. Adding one says that everyone who may add model servers can then use it, and
  removing one says which models stop working. The right to add servers says the same on its page.
- **OpenCode:** "Shared local models" in `/models`. While waiting: "Waiting for a free place (2nd)",
  or "Waiting because of your limit for this model" while there is room.
  Offline: "The server of this model doesn't answer. Try again, or choose another model." The session
  keeps its work, and nothing goes on by itself.

### Known limits

- If someone calls an AI connection of their own "Shared local models" too, a local agent can't choose either
  of them for a remote session until that one has another name.
- After restoring a backup from before migration 0062, sessions that used a shared model come back
  without a connection, and their owner has to choose one again.

### Slices

Each one is useful and can be tested by itself.

1. The updated requirements, then adding a server that the swarm server reaches, the list of its
   models, publishing, access, and the right to add servers.
2. Requests through the server with Chat Completions: the checks, taking turns, and ending when access
   goes. Tested as a device.
3. The models in the plugin's part in OpenCode's server, which #72 adds: local sessions.
4. The agent daemon: remote sessions, pausing and going on.
5. The local address in sandboxes, in containers and virtual machines.
6. Servers on a host's own loopback.
7. Anthropic Messages, OpenAI Responses and Ollama's own API.
8. Limits for each person, and showing the line.

### Security borders and their tests

| Border | Test |
| --- | --- |
| The address and key stay on the server | Marked ones, searched for in OpenCode's files, the daemon, the sandbox, errors and logs |
| Only published models, with access | Double names in every spelling, and losing access in the middle of an answer |
| No way into the private network | Addresses of pictures, redirects and unknown paths, with a listener that must never hear anything |
| Addresses that are never allowed | Each kind, from the server and from a host, also behind a name that changes |
| The worker doesn't rely on the server | A test server sends unknown paths, a second request and refused addresses |
| A sandbox can't pass for another | Two owners on one host, in containers and virtual machines |
| `git` never waits for models | A login while every place for models is taken |

### Files that others change too

| Ticket | Files |
| --- | --- |
| #54 | `links.rs`, `helper/src/main.rs`, `sandbox.proto`, `backend.rs`. Its check for Docker's addresses is needed here |
| #33 | `protocol/src/lib.rs`, `connection.rs`, `worker.rs`, `web.rs`, `main.rs`. The backup has to include the new tables |
| #31 | `sessions.rs`, `agents.rs`, `lasting.rs`, `people.tsx`, `plugin/src/session.tsx` |
| #44 | `agents.rs`, `lasting.rs`, `sandbox.proto`, `agent/src/main.ts`, `ai.tsx` |
| #72 | The plugin's server part, `package.json` and the README. It also moves the plugin's line to `opencode.json` |
| Several | `api.ts`, `plugin/src/server.ts`, `pages.spec.ts`. Previews have to refuse the new port too |
