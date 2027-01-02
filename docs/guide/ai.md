# AI connections

An **AI connection** is your own way to an AI service. Only you can use yours. You choose one for each session, and can change it later.

| | Good for | Where to add it |
| --- | --- | --- |
| [API key](#api-keys) | Any model, paid by use | **AI connections** in the menu under your name |
| [Claude plan](#your-claude-plan) | Pro or Max, which you already pay for | `/swarm-claude` in OpenCode, or **Sign in to Claude** under **AI connections** |
| [ChatGPT plan](#your-chatgpt-plan) | The same at OpenAI | `/swarm-chatgpt` in OpenCode, or **Sign in to ChatGPT** under **AI connections** |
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
that you may use. Nobody has to allow that. Run `/swarm-claude` in [OpenCode](opencode.md). It shows your plans and where you
are signed in. To add one, give it a name, and the page for signing in opens. On the web page, press **Sign in to Claude** under
**AI connections**. If you have machines on several computers, see [the same plan on several computers](#the-same-plan-on-several-computers).

Claude Code itself asks you on that page, also on a phone: you open its link, approve, and paste the code
that you get. You can leave the page and come back, and have 15 minutes each time. OpenCode says when it worked, also if you went on
with something else. Before you sign in, know that:

- The plan has to be your own, and only you may use it.
- Everything that an agent reads for its work goes to Anthropic.
- You sign in once for each computer. It counts for all your machines and sandboxes there, also later ones.
  Your login stays in your own container on that computer.

If you have several plans, such as a private one and one from work, sign in to each, also on the
same computer. You name them, and choose one for each session.

The first time someone does this on a computer, it downloads Claude Code from Anthropic. That takes
about 260 MB on its disk, and as much again for each person who uses a plan there. Claude
Code isn't part of this project.

**At a limit,** you can choose an API key or a ChatGPT plan, but no other Claude plan. `/swarm-claude` and **AI connections** show where you are
signed in, and let you sign out. This stops your agents that use the plan there, and deletes its
login with everything that Claude Code kept. Your other plans and computers stay signed in.

## Your ChatGPT plan

You can use your own ChatGPT plan too, on every machine that you may use. Run `/swarm-chatgpt` in
[OpenCode](opencode.md). It shows OpenAI's rules, asks for a name for the account, and opens OpenAI's page in your browser. If you
have machines on several computers, see [the same plan on several computers](#the-same-plan-on-several-computers). Before you sign in, know that:

- The account has to be your own, and only you may use it.
- OpenAI's [terms](https://openai.com/policies/sign-in-with-chatgpt-terms) only allow this on your
  own computer or "a remote runtime only that user controls". Whoever has root on the machine's
  host could read your login. Nobody asked OpenAI whether a host that someone else runs is
  allowed, so decide for yourself.
- OpenAI forbids "Creating multiple accounts, splitting usage, rotating accounts, or otherwise
  bypassing usage limits". You can add several accounts that you have anyway, but don't use one to
  get around the limit of another.
- Everything that an agent reads for its work goes to OpenAI.
- You sign in once for each computer. It counts for all your machines and sandboxes there, also later ones.
  Your login stays in your own container on that computer.

**On the web page,** also on a phone, press **Sign in to ChatGPT** under **AI connections**. Then **Continue with ChatGPT** opens
OpenAI's page. **The last page won't open, and that's how it should be.** Your browser says that it can't reach 127.0.0.1. Copy the
whole address of that page, go back, and paste it under **Address of the page that didn't open**. Phones only show the start of
the address, but copy all of it. If something is missing, the page says what, and you can try again. You have 15 minutes, and can leave
the page and come back.

![Signing in to ChatGPT on the web page](../pictures/chatgpt-sign-in.png)

**No browser on the computer with OpenCode,** for example over SSH? Open the link on any device and sign in there. Then copy the address
of the last page in the same way, and paste it into OpenCode.

**If it doesn't work,** OpenCode and the web page say why in the same words. What is in brackets there, such as OpenAI's
short code, helps to find the cause. Name these words if you ask for help, but never send anyone the address.

| It says | What to do |
| --- | --- |
| **OpenAI's page ended with an error** | Open OpenAI's page again. Something was wrong there, not in the address that you copied |
| **OpenAI didn't accept this sign-in (invalid_grant)** | Look at chatgpt.com in the same browser which account it is signed in to, and whether that has Plus or Pro. Then try again, and don't wait long before you paste the address |
| **OpenAI doesn't know the client in this address** | Copy all of the new address. Its end was probably missing |
| **OpenAI refused this sign-in** | Try again. If it stays, tell your administrator what is in brackets |
| **OpenAI has a problem right now** | Wait a moment, and try again |
| **OpenAI accepted this sign-in, but …** | OpenAI said yes, but its answer had no login, or one that your agent couldn't check. With **expired** or **too early** in brackets, the clock of the computer where your agent runs is probably wrong |

**At a limit,** the session says so and waits. OpenAI doesn't say until when, so send your prompt again
later. **AI connections** shows your accounts, and lets you rename them and sign out. That stops
your agents that use the account on that computer, ends the login at OpenAI and deletes it. If OpenAI
doesn't confirm it, the page says where to end the login in ChatGPT. Signing a computer out of the swarm doesn't end it.

## The same plan on several computers

A plan has one name, and you sign in to it once on each computer where you want to use it. A computer is called by your
machines there, such as "Linux tower and Build box". Your logins are never copied from one to another.

**For ChatGPT, `/swarm-chatgpt` leads you through all of them,** one after the other, with **Go on with …** in between. Press **Finish later**
at any time. What is done stays, and you can choose the account again later to sign in on another one.

**For Claude, the page that `/swarm-claude` opens does the same** when you add a plan. OpenCode says which computer is done and which one comes
next, and at the end where you aren't signed in yet.

**On the web page,** choose the computers under **Where do you want to use it?** A list at the top then shows which are done. If one can't be
used right now, press **Skip this computer**. **AI connections** has a line for each computer, with **Sign in** or **Sign out**.

![A plan with a line for each computer](../pictures/ai-computers.png)

**A new machine on another computer?** Its page and **Set up your machines** say which of your plans you aren't signed in to there yet. **Sign in**
leads right to that plan.

**Use the same account everywhere:**

- **ChatGPT:** your agents on the other computer check it. If it's another account, nothing is saved. If they can't tell, such as when that
  computer is offline or full, you are asked.
- **Claude:** nobody can see which account you used, so the page asks you.

The question stays under **AI connections** until you answer it. Your agents can use the login already.

If it was another account after all, choose **No, sign out here**, or **Make it an account of its own**. It then gets its own name, and your
sessions on that computer go on with it.

**Each session uses the login on its own computer.** If one ends, only the sessions there stop. If you choose a machine where a plan isn't signed
in, `/swarm` still offers it, and signs you in first. Your agents can't sign in for you. They tell you which plan needs it.

**Two entries for the same account?** You may have signed in under a different name on each computer. In the menu of one of them under
**AI connections**, choose **Same account as another plan**, and which name stays. Your sessions, tasks and usage then belong to one plan,
and nothing stops.

- **ChatGPT:** your agents check that it's the same account, so both computers have to be online.
- **Claude:** nobody can check it, so be sure that you signed in to both with the same Claude account.

To undo it, choose **Make it a plan of its own** in the same menu, and the computer.

To end all logins of a plan at once, choose **Sign out everywhere** in its menu under **AI connections**.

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
