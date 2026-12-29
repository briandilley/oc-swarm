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
| **For the server** | A Linux computer or a Mac that stays on, with [Docker](https://docs.docker.com/engine/install/), its Compose plugin, and Git |
| **For hosts** | One or more Linux computers with Docker and Git. The server's own computer can be the first one |
| **For models** | A computer with Ollama, vLLM or llama.cpp, or an account at an AI service, or both |

All of them have to reach the server's computer over your network or a VPN.

## 1. Install the server

On the computer that will run the server:

```sh
git clone https://github.com/briandilley/oc-swarm.git
cd oc-swarm
./deploy/start
```

The first time, this downloads about 215 MB, checks it and starts everything. At the end, it prints three things:

- **the server's address,** such as `https://192.168.1.20:8080`
- **its fingerprint.** OpenCode shows the same one when you connect it, so keep it
- **a link** for creating your account. It works once, for one hour. If it ran out, run `./deploy/start` again for a new one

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

A **host** is a computer that runs agents. It needs systemd, Docker and Git.
[Which Docker, and how much space](hosts.md#add-a-host) says more.

1. On the web page, open **Hosts** and press **Add host**. Give it a name, such as "Linux tower".

   ![Adding a host](../pictures/setup-add-host.png)

2. On its page, press **Create a code**. You see two commands and the code, which works once, for one hour.

   ![The commands and the code for a host](../pictures/setup-host-code.png)

3. On the new computer, run both. If it's the server's own computer, you have the files already, so you only need the second one:

   ```sh
   git clone https://github.com/briandilley/oc-swarm.git
   cd oc-swarm
   ./deploy/host https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

4. It downloads the host's program and asks for the code. Then it gets the image that sandboxes start from, about 175 MB, and the
   host's page says **Online**.

It starts with the computer from now on. Repeat this for each Linux computer that you want to add.

### Windows

**A Windows computer can't be a host yet.** It's [planned](https://github.com/briandilley/oc-swarm/issues/52).

Until then, you can run Linux in a virtual machine on it, for example with Hyper-V, and follow the steps for Linux in there. To the swarm, that is
a Linux computer like any other. We haven't tried this on Windows.

### Mac

A Mac can be a host for Linux containers. **Agents can't use Xcode there yet,** and nobody has tried the service in step 4, or used a Mac with
Apple silicon as a host. We have only built the program for hosts on one. There is no single command for it, so it takes a few more
steps. [Use a Mac as a host](mac.md) explains each one, and what to set up first: Docker, Apple's command line tools, Rust and Node.

1. Add the host and create a code, as for Linux. Then open **On a Mac, or by hand** below the code, and leave it open.

   ![The command for a Mac](../pictures/setup-host-by-hand.png)

2. On the Mac, get the files, and build and install the host's program:

   ```sh
   git clone https://github.com/briandilley/oc-swarm.git
   cd oc-swarm
   ./crates/helper/build
   (cd agent && npm ci && npm run build)
   cargo build --release -p swarm-worker
   sudo mkdir -p /usr/local/lib/swarm-worker /var/lib/swarm-worker
   sudo install target/release/swarm-worker target/sandbox/* /usr/local/lib/swarm-worker
   sudo chown -R "$(whoami)" /var/lib/swarm-worker
   ```

3. Join with the command from the page, but with the installed program and **without `sudo`**. Enter the code when it asks:

   ```sh
   /usr/local/lib/swarm-worker/swarm-worker join https://192.168.1.20:8080 --fingerprint 3f9a…
   ```

4. Have macOS start it and keep it running:

   ```sh
   cp crates/worker/launchd/swarm-worker.plist target/
   plutil -replace UserName -string "$(whoami)" target/swarm-worker.plist
   plutil -replace EnvironmentVariables.DOCKER_HOST -string \
     "$(docker context inspect --format '{{.Endpoints.docker.Host}}')" target/swarm-worker.plist
   sudo install -m 644 target/swarm-worker.plist /Library/LaunchDaemons/
   sudo launchctl bootstrap system /Library/LaunchDaemons/swarm-worker.plist
   ```

5. Make the image that sandboxes start from. On Linux, the one command does this too:

   ```sh
   docker build --pull -t swarm-tools - < deploy/tools.Dockerfile
   ```

## 4. Offer a machine on it

People don't choose a host, but one of its **machines**, such as "Linux containers". So give the host at least one:

1. On the host's page, under **Machines**, press **Add machine** and give it a name. Then click that name in the list. The next steps are
   on the machine's page, under **Settings**, which is at the top until both are done.

   ![A new machine, with nothing chosen yet](../pictures/setup-machine.png)

2. Next to **Sandboxes**, press **Set up**. Choose Docker, enter the image `swarm-tools`, which the host has already, and how much CPU and
   memory each sandbox gets. Press **Save**.

   ![Docker, with the image swarm-tools](../pictures/setup-machine-sandboxes.png)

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

Each person does this on their own computer, with macOS or Linux, Git and [OpenCode](https://opencode.ai/).

1. Install the plugin. OpenCode gets it from this repository, and later [updates it by itself](opencode.md#keep-it-up-to-date):

   ```sh
   opencode plugin add 'git+https://github.com/briandilley/oc-swarm.git#main::path:plugin'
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

First, the administrator turns this on. On the server's computer, put this line into `deploy/.env`, and run `./deploy/start` again:

```sh
SWARM_PHONES=on
```

Then each person adds their own phone:

1. Install OpenCode Mobile on the phone.
2. On your computer, open the menu under your name, then **Where you're signed in**, and press **Add a phone**.
3. **Have the phone trust the swarm.** Choose **iPhone** or **Android**, scan the QR code with the phone's camera, and install the certificate as the
   page says. On an iPhone, you also have to turn it on in the settings. You do this once. With [a domain](domain.md), this step isn't there.
4. **Connect OpenCode Mobile.** Press **Show a QR code** and scan it with the app. When the page asks whether the phone is yours, press **Yes, it's mine**.

![Adding a phone](../pictures/setup-phone.png)

The swarm is now one more computer in the app, with your machines and all your sessions. [OpenCode Mobile](phone.md) says more, also
about notifications.

## What next?

- [Back up the server](backups.md) before others rely on it.
- [Update the swarm](updates.md) when there is something new.
- Try [several agents on one plan](opencode.md#plans-for-several-agents).
