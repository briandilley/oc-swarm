# Shared coding agents

People use their own AI accounts and share computing capacity.

## Language

### Identity and access

**User**: A person with an individual identity on the platform. A **Bot** counts as one too.
_Avoid_: Account, client

**Bot**: A **User** that is no person and that nobody can sign in as. It belongs to one person, its **owner**, who chooses what it uses and who may give it work in a chat, which is Slack or Discord. Each thread there has one **Session** at a time, which belongs to the bot. A direct message in Discord counts as one thread, until someone starts another conversation.
_Avoid_: Swarm Tag (a working title), service account

**Guest** (of a bot): Someone whom a bot's owner lets give it work, by name, by a channel or by a role. They need no account here. A guest of a Slack workspace is something else, and can't be one. Only Discord has roles.

**Sign-in**: One browser, **Device** or **Phone** where a **User** is signed in. They can end it from any browser.
_Avoid_: Session

**Device**: A computer where a **User** connected OpenCode with our plugin. It can work with its **User**'s **Remote sessions** and give **Approvals**, but do less than a browser, and never anything that needs an **Administrator**.

**Phone**: A phone where a **User** added the swarm to OpenCode Mobile. It is a **Sign-in** of its own, and can only use their **Remote sessions**.
_Avoid_: Device

**Device code**: A short code that a **Device** shows and its **User** enters in a browser to approve it. It works once, for ten minutes.
_Avoid_: Host code

**Fingerprint**: What **Hosts** and **Devices** recognize a server by if it made its certificate itself. It belongs to the certificate's key, so it stays the same when the certificate or the address changes.

**Passkey**: What a **User** can sign in with instead of a password. It stays in their device, password manager or security key, and works at only one address of the server.
_Avoid_: Security key (that is one place to keep a **Passkey**), WebAuthn credential

**Sign-in link**: A private, one-time link where a **User** chooses a password, a **Passkey** or their account at the **Sign-in provider**, which ends everything they signed in with before. An **Administrator** creates it to invite someone, or for someone who lost their way in. The server prints the first one, which sets up the installation, and whoever runs the server can print one for anyone.
_Avoid_: Invitation

**Sign-in provider**: A service outside the installation where **Users** can sign in instead, such as Authentik. It only says who someone is, and never decides what they may do. An **Administrator** connects at most one.
_Avoid_: Provider (unqualified), SSO, identity provider

**Linked account**: The one account at the **Sign-in provider** that belongs to a **User**. The link counts by the ID that the provider gives it, never by a name or email address.
_Avoid_: Provider account (that is at an AI provider)

**Group**: A set of **Users** who can be assigned a **Role** together.

**Role**: A named set of permissions that can be assigned to a **User** or **Group**.

**Runner**: The **Role** that grants permission to run **Tasks** on a specific **Machine**.

**Administrator**: A **User** who manages **Machines**, capacity, and access rules and can inspect other **Users**' operational details and logs, but not their **Sessions**.

**Provider account**: A **User**'s identity with an AI provider.
_Avoid_: Account (unqualified)

**AI connection**: A **User**'s named, private way to access AI services through a **Provider account** using a particular subscription or API credential.

**Claude plan**: A **User**'s own subscription at Anthropic, used as an **AI connection** on each **Host** where they signed in to Claude Code, with a **Plan login** there. It needs no **Administrator**. A **User** can have several on a **Host**, each with a name they choose.
_Avoid_: Claude Max (one of several plans)

**ChatGPT plan**: A **User**'s own subscription at OpenAI, used as an **AI connection** on each **Host** where they signed in, with a **Plan login** there. It needs no **Administrator**. A **User** can have several on a **Host**, one for each **Provider account**.
_Avoid_: Codex plan, OpenAI plan (an API key is also from OpenAI)

**Plan login**: What one **Agent daemon** has for a **Claude plan** or a **ChatGPT plan**. A plan has at most one on each **Host**, and goes with its last one. It has an ID of its own, which only the server and that daemon use.
_Avoid_: Plan, for what is in a daemon

**Usage**: What a **User**'s **Agents** used, added up for each day: tokens, an estimated cost, time and tools. The numbers come from their own **Agent daemons**, so nothing may be limited by them.
_Avoid_: Billing, consumption

**CLI profile**: The private settings and sign-in state an official command-line client maintains for one **User** on one **Host**. Each **Plan login** of a **Claude plan** has its own. Only that **User**'s **Agent daemon** can read it.

**Git connection**: A **User**'s private, reusable link to an identity on a Git host, such as a GitHub account or an SSH identity.

**Credential vault**: The installation's encrypted store for private **AI connection** and **Git connection** credentials that providers permit the platform to manage.

**Git connection scope**: The repositories and actions the Git host authorizes for a **Git connection**.

**Checkout list**: The repositories an **Environment** should fetch when preparing a **Sandbox**.

### Execution

**Swarm**: The **Hosts** that joined one installation, and the **Machines** they offer.

**Host**: A computer that joins the **Swarm** by running one **Host worker**. It can be physical or virtual and offers one or more **Machines**.
_Avoid_: Machine, server

**Host code**: A secret that lets one **Host worker** join as a particular **Host**. It works once, for one hour.

**Machine**: Something a **Host** offers that a **User** can select to run **Agents**, such as Linux containers or Windows virtual machines.
_Avoid_: Host

**Machine budget**: The CPU, memory, storage, and separate limits on running **Sandboxes** and active **Agents** that an **Administrator** allocates to the **Swarm** on one **Machine**.

**Slot**: Room for one **Sandbox** on a **Machine**. A **Sandbox** takes it from the moment it is created until it is deleted, whether or not it runs. An **Agent daemon** takes none.

**Share**: How many **Slots** a **User** may take on a **Machine**, and how many of their **Sandboxes** may run there at once. An **Administrator** sets one for everybody, and exceptions for single people.
_Avoid_: Quota

**Machine capability**: A property of a **Machine** that determines which **Environments** it can run.

**Host worker**: The service responsible for managing **Sandboxes** and enforcing local limits on one **Host**.

**Agent daemon**: The process that runs one **User**'s **Agents** on one **Host** and holds their **Sessions** there. Project code runs in **Sandboxes**, not in the daemon.

**Sandbox backend**: An operator-configured way for a **Host worker** to create, run, and stop **Sandboxes**.

**Directly on the host**: How **Sandboxes** of a **Machine** can run without a container or virtual machine. Each has an account of the computer to itself, and shares Linux or macOS and the network with everything there. It protects least, so an **Administrator** has to confirm it for each **Host**.
_Avoid_: Native, bare metal, local

**Image**: The files a new **Sandbox** starts with, such as a Linux system with tools. Containers download theirs. For virtual machines, an **Administrator** prepares them on the **Host**.

**Script**: What an **Administrator** has done with a **Machine**'s **Image** before **Sandboxes** are made from it, such as installing tools. Each **Host** runs it once, and keeps the result as an **Image** of its own. Only containers have one.
_Avoid_: Dockerfile, build

**Standard setup**: The **Image** and the **Script** that new **Machines** start with.
_Avoid_: Default image, `swarm-tools`

**Draining**: A **Machine** or **Host** state that blocks new **Tasks** while allowing running **Tasks** to finish.

**Environment**: A **User**'s portable configuration for running **Agents** on compatible **Machines**, including permissions and the choice of disposable or persistent **Sandboxes**.

**Environment template**: A starting configuration a **User** can customize to create an **Environment**.

**Sandbox**: An isolated execution space on a **Machine** created from an **Environment**.

**Sandbox helper**: The program inside each **Sandbox** that runs commands and handles files for the **Host worker**. The worker treats its replies as untrusted.

**Terminal**: A shell in a **User**'s own **Sandbox** that they use from a browser. It goes on while no page shows it, and ends with their **Sign-in**, or a day after they last used it.
_Avoid_: Session, console

**Preview**: A program in a **User**'s own **Sandbox**, such as a development server, that they see in their browser at an address apart from the swarm's. It is in a tab of its own, or next to the conversation of a **Session**. Opening it covers whatever listens on that port.
_Avoid_: Tunnel, share

**Shared preview**: One port of a **User**'s **Sandbox** that they let others open as a **Preview**. Whoever has the link and an account can, until the owner stops sharing or 7 days are over.
_Avoid_: Public preview

**Normal network**: What an **Administrator** can choose for a **Machine** so that its **Sandboxes** connect like any program on the **Host**, also to the home network and the **Host**. Containers and virtual machines are still kept apart from each other. **Sandboxes** that run **Directly on the host** can connect to containers there.
_Avoid_: Open network, bridge

**Proxy**: What an **Administrator** can choose instead of the **Normal network**. **Sandboxes** then only reach approved sites or the public internet, never the **Host** or private networks. Programs don't have to know about it.

**Effective network policy**: The outbound destinations a **Sandbox** on a **Machine** with the **Proxy** may reach after applying both the **Machine** and **Environment** restrictions and mandatory platform isolation.

**Disposable sandbox**: A **Sandbox** whose local state is discarded when it is torn down.

**Recovery window**: The time a stopped **Disposable sandbox**'s workspace remains available for recovery after a forced stop.

**Persistent sandbox**: A **Sandbox** whose local state is retained for later use across stops and starts.

**Personal sandbox**: A long-lived **Sandbox** that a **User** has on a **Machine**. They get the first when they set it up, and can add more with names of their own while they have a free **Slot**. **Sessions** in one share its files, tools and sign-ins, and each works in its own **Session folder**.
_Avoid_: Shared sandbox, home

**Asleep**: A **Sandbox** that the **Swarm** stopped because nobody used it for a while, or because another **Session** of its owner needed its place. Only a **Personal sandbox** and those of a **Bot** fall asleep with time alone. Its files stay, and the next prompt wakes it up. One that someone stopped, or that lost its **Host**, isn't asleep.
_Avoid_: Paused, suspended, hibernated

**Keep running**: What the owner of a **Sandbox** chooses so that it doesn't fall asleep for some hours, although nobody uses it. An **Administrator** limits for how long.

**Set up**: What a **User** does once with a **Machine** to get their **Personal sandbox** there. OpenCode only offers **Machines** that are set up.

**Reset**: Replacing a **Personal sandbox** with a new, empty one. **Sessions** that used the old one stay readable, but can't go on.

**Private preview**: An authenticated browser view of a web service in a **Sandbox**, accessible only to its owner, unless they share it. See **Shared preview**.

**Port forward**: A connection from a loopback port on a **User**'s device to a selected TCP service in their **Sandbox**.

**Agent**: A coding assistant that performs work on behalf of a **User**.

### Work and delegation

**Task**: A unit of work assigned to an **Agent** with a specific scope of access.

**Task brief**: The objective, constraints, acceptance criteria, and Git references provided to a **Sub-agent** for a delegated **Task**.

**Task grant**: A permission an **Environment** gives a **Task** to use a particular workspace, tool, **AI connection**, **Shared local model**, or **Git connection**.

**Session**: A conversation with an **Agent** that includes prompts, responses, and approvals.

**Approval**: The answer of a **Session**'s owner to something its **Agent** asks before it acts. It counts once or for the rest of the **Session**.

**Working without asking**: What a **Session**'s owner can choose for its **Agent**, or for all their new **Sessions**. The server then answers in their place, but not about **Shared tools**. An administrator can turn it off for a **Machine**. Without it, the **Agent** asks first.

**Long work**: What a **Session**'s owner hears of once its **Agent** has worked for hours without them. It counts from their last prompt or answer, and only while the **Agent** works. People choose the hours, or never.

**Shared tool**: A tool of an MCP server on a **User**'s **Device**, such as its browser, that their own **Agents** may use. It runs on the **Device**, or at a web address that the **Device** uses for them, and not in the **Sandbox**, so each **Session** needs an **Approval** first.

**Repository**: The Git repository that a **Session** can start from. The **Sandbox** clones it into the **Session folder** before the **Agent** begins.

**Repository guidance**: The `AGENTS.md` and skills in a **Session**'s **Starting point**. They tell its **Agent** how to work, but can't run anything or change its permissions.

**Agent text**: What each new **Agent** is told about where it works, before the **Repository guidance**. The swarm has one, and a **Machine** can have its own instead. It only informs, and can't change what an **Agent** may do. Pages call it "What agents are told".

**Starting point**: How the files in a **Session**'s workspace were before its **Agent** did anything, such as a fresh clone of a **Repository** or an empty folder. The changes that a person reviews are the differences from it.

**Session folder**: The folder in a **Personal sandbox** where one **Session** works, with its own copy of the code. It keeps work apart, but doesn't protect it from other **Sessions** there.

**Session transcript**: The record of prompts, replies, and tool output in a **Session**. The **Host** has the original and the server a copy, which only the **Session**'s owner can read or delete.

**Prompt file**: A file that a **User** adds to a prompt. The **Agent** gets it in its **Sandbox**, and the AI is also shown pictures. The server has its contents only until then. People see "files" of a prompt.

**Remote session**: A **Session** with an **Agent** on a selected remote **Machine**.

**Delegation**: Assignment of a **Task** from an existing conversation to another **Agent**, with progress and results returned to that conversation.

**Orchestrator**: An **Agent** that coordinates delegated **Tasks** from the originating conversation.

**Sub-agent**: An **Agent** assigned a **Task** by an **Orchestrator**.
_Avoid_: Subagent, which is something else

**Subagent**: What an **Agent** starts by itself, through OpenCode, for a part of its own work. It belongs to the same **Session** and **Sandbox**, uses the same **AI connection**, and stops along with its **Agent**. This is OpenCode's word, so people see it too.
_Avoid_: Sub-agent, helper

**Delegation plan**: A set of **Tasks** that an **Orchestrator** proposes and a **User** approves as a whole, with what each may use, and limits for time and messages. Each change before that is a new version. The server starts a **Session** for each **Task**, and stops them all when the plan ends. People see "Plan for 2 agents" or "plan for agents".
_Avoid_: Plan alone, since a **Claude plan** and a **ChatGPT plan** are something else; delegation, in what people see

**Task branch**: A dedicated Git branch for changes made by a single **Task**.

### Models

**Model server**: A self-hosted service that loads models and runs inference, such as vLLM or Ollama. An **Administrator**, or a **User** whom one allows to, adds it to the installation.

**Shared local model**: A model that whoever manages its **Model server** published for certain **Users**. Until then, nobody else sees it. Every **User** has one built-in **AI connection** for all of theirs, which nobody can rename or disconnect.

**Model grant**: Permission for a **User**, a **Group**, or everyone in the installation to use a particular **Shared local model**.

## Relationships

- A **User** can link several **Provider accounts** from the same provider.
- One **Provider account** can have multiple **AI connections**. A subscription and a metered API key are separate choices even when they access the same model.
- An **Environment** can allow several **AI connections** and **Shared local models** and designate one default across both. A **Task** receives access only to its selection.
- A **Claude plan** has one **Plan login** with a **CLI profile** in the **Agent daemon** of its **User** on each **Host** where they signed in, and works on all **Machines** of that **Host** that they can use. A **Session** uses only the plan that its **User** chose, with the login on its own **Host**.
- A **ChatGPT plan** has one **Plan login** in the **Agent daemon** of its **User** on each **Host** where they signed in, and works on all **Machines** of that **Host** that they can use. A **Session** uses only the plan that its **User** chose, with the login on its own **Host**.
- One **Git connection** can serve multiple **Environments**. Each has its own **Checkout list**, but the Git host controls **Git connection scope**.
- A **Machine** can run multiple **Agents** concurrently.
- A **Model grant** and the **Runner** role are independent. A **Model server** can run on a host outside the **Swarm**.
- A **Host** can offer several **Machines**, which share its capacity and go offline together. A **Machine** belongs to one **Host**.
- A **Host worker** manages one **Agent daemon** for each **User** active on its **Host**.
- A **Machine** has one operating system and uses one **Sandbox backend**. The **User** selects the **Machine** based on its **Machine capabilities**.
- One **Environment** can create many **Sandboxes**. Each **Sandbox** belongs to one **Machine**.
- Each **Sandbox** belongs to one **User**. Persistence determines what survives a stop.
- A **User** has one **Personal sandbox** on each **Machine** that they set up, and may have more later. A **Session** works in one of them, or in a new **Sandbox** of its own for code that the **User** doesn't trust.
- A running **Sandbox** can have zero or more active **Agents**. A **Session** reconnect does not create another **Sandbox** or **Agent**.
- A **Task grant** applies to one **Task**, even when the initiating **User** is an **Administrator**.
- Each **Sub-agent**'s **Task grants** must fit within the approved **Delegation plan**.

## Example dialogue

> **Developer:** If I link a second Claude subscription, do I need a second **User**?
>
> **User:** No. Both **Provider accounts** belong to me.
>
> **Developer:** If I save a “Linux / Node” **Environment**, is an **Agent** running?
>
> **User:** No. I've saved the settings. The **Agent** does the work, and its project code runs in a **Sandbox**.
