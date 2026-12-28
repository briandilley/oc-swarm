# Requests to shared models go through the server

Alex runs vLLM, Ollama or llama.cpp at home, and wants Riley to use its models from OpenCode, from
remote agents, and from programs in a sandbox. Riley shouldn't learn where the model server is or
what its key is, and shouldn't get any other way into Alex's network.

So every request goes through the swarm's server. It checks each time who asks and whether they may
use that model, waits until the model server has a free place, and adds the key. This is different
from AI connections, whose keys go to the agent daemon
([ADR 0009](0009-send-ai-credentials-to-the-agent-daemon.md)): those belong to the person who uses
them, and these don't.

| | Address and key stay hidden | Losing access counts at once | People take turns |
| --- | --- | --- | --- |
| **Through the server** | Yes | Yes | Yes |
| Straight from the agent daemon | No, the host has them | Only if the daemon obeys | No |
| A gateway that someone installs, such as LiteLLM | Yes | Needs its own accounts | Depends on it |

It costs a detour. That matters little next to the time that a model takes for each word.

## Nothing is translated

A model has one of four protocols: Chat Completions, Anthropic Messages, OpenAI Responses or
Ollama's own API. Whoever uses it has to speak the same. The server reads each request, because some
could do more than use the model, and refuses those. It doesn't change what is left, except for the
model's name if people know it by another one. [What a request may
contain](../research/shared-models.md#what-a-request-may-contain) has the list, and why.

Only fields that are known to be harmless pass, in their exact spelling. A list of forbidden ones
would miss what the next version of a model server adds. The price is that a program can use a new
field only after we add it. The refusal names the field.

## Taking turns

Each model server has one line, in memory, because requests end with the server anyway. The next
place goes to whoever had their last turn the longest ago, so many requests don't help anyone. Someone
who waits hears their place in line, and a new session's title costs no turn of its own.
[Taking turns](../research/shared-models.md#taking-turns) has the rules.

Someone who loses access, signs out or leaves also loses their place, in the middle of an answer too.

## Programs in a sandbox need no key

Every sandbox has the models of its owner at an address of its own, from the start. The worker says
which sandbox asks, as it does for `git` logins
([the architecture](../architecture.md#how-git-gets-a-login)), and the server checks that the sandbox runs
on that host and that its owner still has access. A key in the sandbox would be one more secret that
could leak, and someone would have to set it up.

So every program there can use up its owner's turns, also one that the owner doesn't trust. It
can't use more than that. A web page that a browser in the sandbox shows can't use it: requests that
name another site as their origin are refused.

## Agents on a host

An agent daemon gets no key either, and no address. The worker says which daemon asks, and the
daemon for which session. The server answers only if that session works in this daemon right now and has that
model, and if the daemon's person may still use it. So someone who takes over a daemon can use the models of the sessions
that work in it, for as long as they do, and nothing else.

Everyone has one built-in AI connection for all of their shared models, which nobody can rename or
disconnect. The alternative was one for each model or model server. Those would come and go as
administrators change something, and sessions would lose their connection each time.

An agent never changes to another model by itself, because that one may cost money or belong to
someone who shouldn't see the conversation. It needs a model that can use tools, so others aren't offered.

A session has a shared model's ID, and pages show its name. The server keeps that name for each person
who chose the model. Whoever loses a model sees it as it was called then, and not what it is called
later. For anyone else, the ID says no more than one that doesn't exist. After a restore, that is also so
for someone who only got the model after the backup.

## Who can add a model server

Administrators, and people whom an administrator allows to. This is a real power: whoever has it
decides where the swarm's server sends requests, also in the private network. The page says so before
an administrator gives it.

- People manage what they added, and administrators everything. If someone loses the right or is
  removed, their model servers stay and administrators manage them. Others may work with those models.
- To share a model, they see everyone's username and the names of all groups.
- A key is encrypted for one model server at one address. With another address, someone has to
  enter it again. Otherwise an administrator, or whoever took over their browser, could have
  somebody's key sent to themselves.
- Publishing a model and giving access to it go to the audit log. Its address doesn't, because the
  page has it.

## Where the server connects

It looks up a name for each connection, checks every address that it finds, and connects to
exactly those. It never follows a redirect. It refuses:

- itself: loopback, and any address on which it could listen
- its database
- link-local addresses and the other places where rented computers get credentials, multicast,
  and everything else that isn't an ordinary public or private address
- public addresses without HTTPS

Every request to a model server has a header that says so, and our server answers no request that
has it. So a model server can't be the swarm itself, whichever name or proxy leads there.

## Model servers that only a host reaches

Many model servers only listen on their own computer, and Ollama does so by default. If that computer
is a host, its worker can pass the requests on. Nobody has to open a port for that.

An administrator lists on the host's page which addresses it reaches: one address and one port each,
without ranges or wildcards. The list starts empty. People who may add model servers choose from it,
and can't enter another address for a host. Changes to it go to the audit log. If an address is taken
away, nobody can use the models behind it any more, and running answers from there end.

**The list is on the server**, like everything else about a host. A file on the host would be safer if
somebody takes over the server, because they couldn't change it. But then Alex would have to sign in to
that computer for each change, the page could only show what the worker last said, and it couldn't say
which models stop working. Someone with the server can already run programs of their choice in
sandboxes on every host, and can read all prompts.

So whoever takes over the server can add any address to the list. What they get with that is new,
because until now nothing led from the server to a service that only listens on a host. The worker
doesn't rely on the server for the rest, and checks each request itself:

- It reads the request, and only lets through those of the four protocols and those that list models.
  They could use every model server on the host or in its network, and find out which ports answer. They
  can't load, delete or stop models, or use another kind of service, unless it has one of those few paths.
- It makes a new request with only the type, the key and the version of the protocol, so nothing else
  can hide in there. One connection carries one request.
- It looks up a name for each connection, checks every address that it finds, and connects to exactly
  those. It refuses the special addresses that the server refuses too, the networks of Docker's
  containers, and the swarm's own server. A name can't lead to loopback, except for `localhost`. So a
  listed name can't later lead to a service that only listens on that computer.
- It never follows a redirect, and leaves out where that would lead.

Requests to models have places of their own, 128 for each host, so that they can't hold up its
sandboxes. A sandbox can't use this way. It only gets to models through the server, like before.

The page warns that prompts and the key travel unencrypted with `http`, and that this isn't meant for
sharing a personal key of an AI service.

## What we accept

- Whoever runs the model server can read all prompts, and so can the swarm's server on their way.
- Somebody with the right can find out which addresses in the private network answer, from how
  the page explains a failure. They could have the swarm send requests there anyway.
- Whoever may add models can work out that a shared model's name is in use, also by one they can't
  see, because programs choose a model by its name and it has to be unique for everyone.
- `https` needs a certificate that browsers accept. For others, `http` in the private network
  remains.
