# AI connections

An **AI connection** is your own way to an AI service. Only you can use yours. You choose one for each session, and can change it later.

| | Good for | Where to add it |
| --- | --- | --- |
| [API key](#api-keys) | Any model, paid by use | **AI connections** in the menu under your name |
| [Claude plan](#your-claude-plan) | Pro or Max, which you already pay for | **AI connections**, then **Sign in to Claude** |
| [ChatGPT plan](#your-chatgpt-plan) | The same at OpenAI | `/swarm-chatgpt` in OpenCode |
| [Shared local models](#shared-local-models) | Models on your team's own hardware, without a key | Nothing to add. Someone shares them with you |

## Change it in the middle of a session

A session keeps its conversation when you choose another model or connection. In OpenCode, use `/models`, or
`/swarm-model` to type a model's name. **The new service then gets the whole conversation,** so you are asked first.

**Nothing changes by itself.** If a plan reaches its limit, a model can't be reached or a login ends, the session says so and
waits. It never goes on with another connection, or one that costs more, unless you choose that.

## API keys

Press **Add connection**. You can use Anthropic, OpenAI and OpenRouter, or enter the address of any service that is compatible with
OpenAI. Models in your own network are [shared models](shared-models.md) instead.

If you saved a key for Anthropic, OpenAI or OpenRouter in OpenCode, `/swarm-add-account` copies it from there.

**Your keys stay out of sandboxes.** Agents run apart from their sandboxes, in a container on the host that can only
reach the AI services you chose. It holds your key in memory while you use it, and stops
15 minutes after your last session went quiet. The server keeps keys encrypted, and never shows them again.

**The server also takes your saved keys out of everything agents say and do** before it keeps or
shows that. It can't recognize a key
that is written differently, such as in Base64 or split over several messages, one with
fewer than 8 characters, or one that you disconnected before. Your key can also be in files
in the sandbox if you put it there. If an agent wants to use one of your shared tools, or write to
another agent, with a key in it, that doesn't happen, and the agent hears why.

**Services without a key:** turn on **It needs no key** when you add
one. If you enter an ordinary word instead, such as "password", you see "[key removed]" wherever an
agent writes that word. To change that later, choose **It needs no key** in the connection's menu.
If it was a real key, revoke it at the service first, because the server then stops removing it.

## Your Claude plan

You can use your own Claude plan, such as Pro or Max, on every machine
that you may use. Nobody has to allow that. Open **AI connections**, then **Sign in to Claude**.
Claude Code itself asks you there, also on a phone: you open its link, approve, and paste the code
that you get. You can leave the page and come back, and have 15 minutes each time. Before you sign
in, know that:

- The plan has to be your own, and only you may use it.
- Everything that an agent reads for its work goes to Anthropic.
- You sign in once for each host. Your login stays in your own container there.

If you have several plans, such as a private one and one from work, sign in to each, also on the
same host. You name them, and choose one for each session.

The first time someone does this on a host, it downloads Claude Code from Anthropic. That takes
about 260 MB on the host's disk, and as much again for each person who uses a plan there. Claude
Code isn't part of this project.

**At a limit,** you can choose an API key or a ChatGPT plan, but no other Claude plan. **AI connections** shows where you are
signed in, and lets you sign out. This stops your agents that use the plan there, and deletes its
login with everything that Claude Code kept. Your other plans stay signed in.

## Your ChatGPT plan

You can use your own ChatGPT plan too, on every machine that you may use. Run `/swarm-chatgpt` in
[OpenCode](opencode.md). It asks for a machine, shows OpenAI's rules, asks for
a name for the account, and opens OpenAI's page in your browser. Before you sign in, know that:

- The account has to be your own, and only you may use it.
- OpenAI's [terms](https://openai.com/policies/sign-in-with-chatgpt-terms) only allow this on your
  own computer or "a remote runtime only that user controls". Whoever has root on the machine's
  host could read your login. Nobody asked OpenAI whether a host that someone else runs is
  allowed, so decide for yourself.
- OpenAI forbids "Creating multiple accounts, splitting usage, rotating accounts, or otherwise
  bypassing usage limits". You can add several accounts that you have anyway, but don't use one to
  get around the limit of another.
- Everything that an agent reads for its work goes to OpenAI.
- You sign in once for each host. Your login stays in your own container there.

**No browser on this computer,** for example over SSH? Open the link on any device and sign in there. The last page can't
open then, which is fine: copy its address, which starts with `http://127.0.0.1`, and paste it
into OpenCode. You have 15 minutes.

**At a limit,** the session says so and waits. OpenAI doesn't say until when, so send your prompt again
later. **AI connections** shows your accounts, and lets you rename them and sign out. That stops
your agents that use the account, ends the login at OpenAI and deletes it on the host. If OpenAI
doesn't confirm it, the page says where to end the login in ChatGPT. Signing a computer out of the swarm doesn't end it.

## Shared local models

If someone in the swarm [shares models](shared-models.md) with you, choose "Shared local models" as the AI connection,
and then a model. You need no key. It only has models that can use tools, because agents can't work without them.

What the agent reads goes through the swarm to that model, and to no AI company. Whoever runs the swarm's server or the model's server could
technically read it.

If others use the model too, the agent waits for its turn, and the
session shows its place in line. If there is room and only your own limit for this model holds it
back, the session says that instead. If the model can't be reached, or nobody shares it with you any more, the session says so
and keeps its work.

## Disconnect one

Disconnecting an AI connection stops every agent that uses it. In each of those sessions you
can choose another connection and a model, and the conversation goes on in the same sandbox.
If a machine is offline at that moment, an
agent there may use the key until the machine is back or stops by itself. The page tells you,
so that you can revoke the key at the service.
