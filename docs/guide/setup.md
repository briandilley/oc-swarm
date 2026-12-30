# Set up a swarm, step by step

At the end, you have a server, one or more hosts, a local model, a second person, and OpenCode on a laptop and a phone. In this
example, **Alex** runs the swarm and **Riley** uses it.

1. [Install the server](#1-install-the-server)
2. [Create your account](#2-create-your-account)
3. Add a host, on [Linux](#3-add-a-linux-host), [Windows](#windows) or a [Mac](#mac)
4. [Offer a machine on it](#4-offer-a-machine-on-it)
5. [Connect a server with models](#5-connect-a-server-with-models)
6. [Add a person, and choose what they can use](#6-add-a-person-and-choose-what-they-can-use)
7. [Connect OpenCode on your laptop](#7-connect-opencode-on-your-laptop)
8. [Connect OpenCode on your phone](#8-connect-opencode-on-your-phone)

![Riley at a desktop and Alex on a phone, the swarm's server with three hosts, and two model servers](../pictures/swarm.svg)

**What you need:**

| | |
| --- | --- |
| **For the server** | A Linux computer or a Mac that stays on, with [Docker](https://docs.docker.com/engine/install/) and its Compose plugin |
| **For hosts** | One or more Linux computers with Docker. The server's own computer can be the first one |
| **For models** | A computer with Ollama, vLLM or llama.cpp, or an account at an AI service, or both |

All of them have to reach the server's computer over your network or a VPN.

## 1. Install the server

On the computer that will run the server:

```sh
curl -fsSL https://ocswarm.com/install.sh | sh
oc-swarm server
```

The first line installs the program `oc-swarm`, which looks after everything here. It says where it goes, and may ask for your password. With
Homebrew, use `brew install briandilley/oc-swarm/oc-swarm` instead.

The second line starts the server. The first time, it downloads about 350 MB, checks it and starts everything. At the end, it prints three things:

- **the server's address,** such as `https://192.168.1.20:8080`
- **its fingerprint.** OpenCode shows the same one when you connect it, so keep it
- **a link** for creating your account. It works once, for one hour. If it ran out, run `oc-swarm server` again for a new one

Give this computer a fixed address in your router's settings, so that everyone still finds it later. The server
[starts again with the computer](server.md#after-the-computer-restarts), as long as Docker does.

## 2. Create your account

1. Open the link, on any device in the same network. Your browser warns that it doesn't know the server's certificate, because the
   server made it itself. Go on.
2. Under **Set up this server**, enter a username and a password with at least 12 characters, and press **Create
   administrator**.

![Creating the first account](../pictures/setup-first-account.png)

You're signed in now, and you are the administrator. That lets you add people, hosts and machines.

Nothing else has to be configured. For later, look at [all settings](server.md#settings), [a domain of your own](domain.md), and above all
[backups](backups.md).

## 3. Add a Linux host

A **host** is a computer that runs agents. It needs systemd and Docker.
[Which Docker, and how much space](hosts.md#add-a-host) says more.

1. On the web page, open **Hosts** and press **Add host**. Give it a name, such as "Linux tower".

   ![Adding a host](../pictures/setup-add-host.png)

2. On its page, press **Create a code**. You see two commands and the code, which works once, for one hour.

   ![The commands and the code for a host](../pictures/setup-host-code.png)

3. On the new computer, run both. If it's the server's own computer, you have the program already, so you only need the second one:

   ```sh
   curl -fsSL https://ocswarm.com/install.sh | sh -s -- 0.1.0
   oc-swarm host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

4. It downloads the host's program and asks for the code. The host's page then says **Online**.

It starts with the computer from now on. Repeat this for each Linux computer that you want to add.

### Windows

**A Windows computer can't be a host yet.** It's [planned](https://github.com/briandilley/oc-swarm/issues/52).

Until then, you can run Linux in a virtual machine on it, for example with Hyper-V, and follow the steps for Linux in there. To the swarm, that is
a Linux computer like any other. We haven't tried this on Windows.

### Mac

A Mac with Apple silicon can be a host for Linux containers. For Xcode, it can also have
[sandboxes directly on the Mac](mac.md#sandboxes-directly-on-the-mac).

1. Install Docker there, and see that the Mac doesn't go to sleep. [Use a Mac as a host](mac.md#before-you-start) says how.
2. Then follow the steps for Linux above. The page shows the same commands for a Mac. Run them **without `sudo`**, as the user who runs
   Docker there. They ask for that user's password.
3. macOS may say that a background item was added. Leave that on, because it starts the host's program.

We tried this on one Mac. Nobody has restarted a Mac that is a host yet.

## 4. Offer a machine on it

People don't choose a host, but one of its **machines**, such as "Linux containers". So give the host at least one:

1. On the host's page, under **Machines**, press **Add machine** and give it a name. Then click that name in the list. The next steps are
   on the machine's page, under **Settings**, which is at the top until both are done.

   ![A new machine, with nothing chosen yet](../pictures/setup-machine.png)

2. Next to **Sandboxes**, press **Set up**. Docker, an image and [a script that adds tools](hosts.md#the-image-and-its-script) are filled in. Choose how many
   CPU cores and how much memory each sandbox gets, and press **Save**. Once you have
   chosen the network too, the host downloads about 500 MB for this, and the first sandbox waits some minutes for it.

   ![Docker, with the image debian:13 and the standard script](../pictures/setup-machine-sandboxes.png)

   Agents can then install system packages in their sandboxes, if the host has Docker 29.10.1 or newer. If people who don't trust each other share this machine,
   [turn that off or use virtual machines](hosts.md#let-agents-install-system-packages).

3. Next to **Network**, press **Choose**. With **Normal network**, most things work at once, but sandboxes also reach your home network.
   With **Through the proxy**, they only reach [the sites that you approve](hosts.md#choose-how-sandboxes-connect). The list has the usual ones already.

   ![The proxy, with its approved sites](../pictures/setup-machine-network.png)

4. Under **Who can use it**, choose yourself and press **Give access**. Administrators don't get it by themselves.

## 5. Connect a server with models

Skip this if you only want to use AI services. Otherwise, any computer that runs Ollama, vLLM or llama.cpp can serve everyone in the swarm. It doesn't have to be a host.

1. On that computer, have the model server listen in your network. For Ollama, set `OLLAMA_HOST=0.0.0.0`, and
   `OLLAMA_CONTEXT_LENGTH` to 64000 or more, because agents need a long context. Then everyone in your network can reach Ollama, and it asks
   for no password.
2. On the web page, open **Shared models** and press **Add model server**. Enter a name and its address, such as
   `http://192.168.1.30:11434`.

   ![Adding a model server](../pictures/setup-model-server.png)

3. The page lists its models. Press **Publish** next to one. Check that it can use tools, because agents can't work without them.
4. Under **Who can use it**, choose **Everyone** or **Only you for now**, and press **Publish**. To change that later, click the model's name.

   ![Choosing who can use a model](../pictures/setup-model-access.png)

If the model server runs on one of your hosts, it [doesn't have to listen in the network](shared-models.md#share-models-that-run-on-a-host).

**AI services** need no setup by an administrator. Everyone adds [their own keys and plans](ai.md).

## 6. Add a person, and choose what they can use

1. Open **People**, press **Add person**, and enter a username, such as "riley".
2. On their page, press **Create a link**, and send it to them privately. It works once, for three days. They open it, choose
   a password, and press **Save and sign in**.

   ![Riley's page with a new sign-in link](../pictures/setup-person.png)

3. Give them a machine: open **Hosts**, the host and the machine. Under **Who can use it**, choose them and press **Give access**.

   ![Who can use a machine](../pictures/setup-machine-access.png)

4. If you published a model only for yourself, add them on the model's page in the same way.

**For more than a few people,** make a group under **People** and give the machine to the group. New members then get everything at once.

| They should | Do this |
| --- | --- |
| Take up less, or more, than others | On the machine's page, change **Limits** |
| Help you run the swarm | On their page, give them the **Administrator role** |
| Add model servers | On their page, press **Allow** next to **Model servers** |

[People and access](people.md) has the rest, such as passkeys and sign-in with a service that you already have.

## 7. Connect OpenCode on your laptop

Each person does this on their own computer, with macOS or Linux and [OpenCode](https://opencode.ai/).

1. Install the plugin. OpenCode gets it from npm, and later [updates it by itself](opencode.md#keep-it-up-to-date):

   ```sh
   opencode plugin add oc-swarm@latest
   ```

2. If OpenCode is open, close it.
3. Run `opencode`, type `/swarm`, and enter the server's address. Compare the fingerprint with the one from step 1, and type `yes` if they're
   the same.
4. Your browser opens. Sign in, type the code that OpenCode shows, and press **Continue** and **Allow**.

   ![Allowing OpenCode to sign in as Riley](../pictures/setup-approve-opencode.png)

5. Type `/swarm` again and choose a machine. The first time, a page opens where you set up your sandbox there.
6. Give your agents an AI, unless you use a shared model: `/swarm-add-account` copies an API key from OpenCode, and `/swarm-chatgpt` signs in to
   your ChatGPT plan. For a Claude plan, open **AI connections** on the web page.
7. Type `/swarm` once more, choose the machine, the AI connection and a model, and tell the agent what to do.

![From /swarm to a finished task](../pictures/opencode-flow.gif)

[OpenCode](opencode.md) explains everything that you can do there.

## 8. Connect OpenCode on your phone

Each person adds their own phone. If you don't want phones in your swarm, [turn them off](phone.md#turn-it-off).

1. Install OpenCode Mobile on the phone.
2. On your computer, open the menu under your name, then **Where you're signed in**, and press **Add a phone**.
3. **Have the phone trust the swarm.** Choose **iPhone** or **Android**, scan the QR code with the phone's camera, and install the certificate as the
   page says. On an iPhone, you also have to turn it on in the settings. You do this once. With [a domain](domain.md), this step isn't there.
4. **Connect OpenCode Mobile.** Press **Show a QR code**. In the app, tap **Scan Code** and scan it. When the page asks whether the phone is
   yours, press **Yes, it's mine**. If that doesn't work, [this may help](phone.md).

![Adding a phone](../pictures/setup-phone.png)

The swarm is now one more computer in the app, with your machines and all your sessions. [OpenCode Mobile](phone.md) says more, also
about notifications.

## What next?

- [Back up the server](backups.md) before others rely on it.
- [Update the swarm](updates.md) when there is something new.
- Try [several agents on one plan](opencode.md#plans-for-several-agents).
