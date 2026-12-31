# Shared models

![Model servers and their models](../pictures/shared-models.png)

If you run vLLM, Ollama, llama.cpp or another model server yourself, others in the swarm can use its
models. They never see its address or key. The swarm doesn't install it, or download models.

1. Open **Shared models** and press **Add model server**. Enter its address, such as
   `http://192.168.1.30:11434`, its key if it has one, and how many requests it handles at once. With
   `http`, everyone's prompts and the key travel unencrypted through your network. A public address
   needs `https`.
2. The page lists the server's models. Press **Publish** next to one, or **Enter by hand** if it isn't
   there. Check what the page couldn't find out: the protocol, the context and whether the model can
   use tools. Agents can't work without tools, and need a context of about 64,000 tokens for coding.
3. Choose **Everyone**, or **Only you for now** and then add people and groups on the model's page.
   Until you publish a model, nobody else sees it.

People then find it in [OpenCode](opencode.md), for [agents](sessions.md) on every
machine, and in [programs in their sandbox](#use-shared-models-in-a-sandbox). If you hide or remove a
model, or take someone's access away, answers that are still being written end at once.

If the model runs in Ollama, set `OLLAMA_CONTEXT_LENGTH` there to at least the context that you enter.
With Anthropic Messages, which Claude Code needs, and with OpenAI Chat Completions, Ollama cuts off
longer prompts without saying so. For OpenCode, choose Ollama's own API.

At a busy model server, people take turns, however much each of them asks. If you still want to hold
someone back, press **Add limit** on the model's page, and enter how many requests they can have at
once or per minute. What goes over that waits, while everyone else goes ahead. Nobody has a limit
at first.

Administrators can add model servers. To let someone else do it, open them under **People** and press
**Allow** next to "Model servers". They can then point the swarm at addresses in your private
network, so only choose people you trust with that.

## Let bots use a model

A [bot](bots.md) can't use a shared model at first, also if its owner can. On the model's page, turn on **Also for bots of these people** to change that. Then everyone who may give work
to such a bot uses the model through it, such as a whole channel in Slack or Discord. Turning it off counts at once. Your own bots can use the models of your own model servers without it.

## Share models that run on a host

Ollama and others often only listen on their own computer. If that is one of your hosts, you don't have
to open a port. On the host's page, under "Model servers that this host reaches", add its address,
such as `127.0.0.1:11434`. Then add the model server under "Shared models", and choose the host under
"Reached from".

Everyone who may add model servers can use the addresses in this list, but only to ask models and
list them. Adding or removing one shows in the audit log. If you remove an address, nobody can use
the models there any more.

If a model server listens in your network, choose the swarm server there instead. That also works
while your hosts are offline.

## Use shared models in a sandbox

Sandboxes that run [directly on a host](directly-on-a-host.md) don't have this yet. Agents
there can use shared models like everywhere else.

Programs in your sandbox can use the shared models that you may use, without a key.
`SWARM_MODELS_URL` has their address, which only works inside the sandbox:

```sh
curl $SWARM_MODELS_URL/v1/models
```

Most programs want `$SWARM_MODELS_URL/v1` as the address of an OpenAI-compatible service, and any
text as its key. Claude Code wants the address in `ANTHROPIC_BASE_URL`, any text in
`ANTHROPIC_API_KEY`, and the name of the model in both `ANTHROPIC_MODEL` and
`ANTHROPIC_DEFAULT_HAIKU_MODEL`.

Each model only works with the one protocol that whoever shared it chose. `/v1/models` lists those
that speak a protocol of OpenAI or Anthropic, and `/api/tags` those with Ollama's own API. If a request
uses the wrong one, the error names the right one. What programs ask counts as yours when people
take turns.
