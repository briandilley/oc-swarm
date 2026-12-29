# Compared with others

OpenCode Swarm is young, and no stable version is out yet. [What works today](status.md) says more. Checked on 29 December 2026. Each answer
links to where it comes from, mostly the makers' own pages. We read those, but didn't test the other products for this.

| | OpenCode Swarm | T3 Code | Claude Code in the cloud | Coder | OpenCode on its own |
| --- | --- | --- | --- | --- | --- |
| **Where agents run** | [On computers that you have already, several in one swarm](hosts.md) | [On your computer, or on a server of yours](https://github.com/pingdotgg/t3code/blob/main/docs/user/faq.md) | [In a virtual machine at Anthropic](https://code.claude.com/docs/en/cloud-environments). Team and Enterprise plans can use [machines of their own, in a beta](https://code.claude.com/docs/en/self-hosted-environments) | [On your own infrastructure](https://coder.com/docs/coder-agents) | [On your computer, or on a server of yours](https://opencode.ai/docs/web/) |
| **Which AI** | [API keys, a Claude or ChatGPT plan, and models on your own hardware](ai.md) | [Through the agents that you have, such as Claude Code or Codex, with their plans. No local models](https://github.com/pingdotgg/t3code/blob/main/docs/user/faq.md) | [Only Claude](https://code.claude.com/docs/en/llm-gateway) | [The services that an administrator adds, and models on your own hardware](https://coder.com/docs/coder-agents) | [Nearly any service, several plans, and local models](https://opencode.ai/docs/providers/) |
| **What keeps agents from your files** | [A sandbox, usually a container or a virtual machine](how-it-works.md#what-is-kept-apart) | [Agents run commands without asking, unless you change that](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md). We found no sandbox | [A new virtual machine for each session](https://code.claude.com/docs/en/cloud-environments) | [A workspace apart from the agent](https://coder.com/docs/coder-agents/architecture). [Your template](https://coder.com/docs/templates) says what it runs on | [Agents run commands without asking, unless you change that](https://opencode.ai/docs/permissions/). [No sandbox](https://github.com/anomalyco/opencode/blob/dev/SECURITY.md) |
| **Several people, shared compute** | **Shared compute:** [everyone has an account and gets a fair part of each computer](people.md#decide-who-uses-what) | [A link lets one guest into a thread for 24 hours](https://github.com/pingdotgg/t3code/blob/main/docs/user/guest-links.md). We found no accounts for a team | [Team and Enterprise plans, with shared settings for these machines](https://code.claude.com/docs/en/cloud-environments) | [Made for teams, with single sign-on and roles. Groups and quotas are paid](https://coder.com/pricing) | [One password for the whole server](https://opencode.ai/docs/web/) |
| **Goes on while your laptop is closed** | [Yes, on your hosts](how-it-works.md) | [Yes, if it runs on another computer that stays on](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md) | [Yes](https://code.claude.com/docs/en/claude-code-on-the-web) | [Yes, agents run on the server](https://coder.com/docs/coder-agents/architecture) | [Yes, if it runs on a server that stays on](https://opencode.ai/docs/web/) |
| **Open source, and what it costs** | **100% free at every size.** [All of it is open source (MIT)](../../LICENSE). You only pay for your AI and your own computers | [Free and open source (MIT)](https://github.com/pingdotgg/t3code/blob/main/docs/user/faq.md). Its relay is [free for 3 computers](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md) | [Not open source](https://github.com/anthropics/claude-code/blob/main/LICENSE.md). [Part of a paid Claude plan](https://code.claude.com/docs/en/claude-code-on-the-web) | [Open source (AGPL-3.0)](https://github.com/coder/coder/blob/main/LICENSE), except [its enterprise part](https://github.com/coder/coder/blob/main/LICENSE.enterprise). The free version runs [up to 5 agents at once](https://coder.com/docs/coder-agents/licensing-usage). [Groups, quotas and the audit log are paid](https://coder.com/pricing) | [Free and open source (MIT)](https://github.com/anomalyco/opencode/blob/dev/LICENSE) |
| **What you have to set up** | [A server, a host with a machine on it, and a plugin for each person](setup.md) | [One app, and at least one agent](https://github.com/pingdotgg/t3code/blob/main/docs/user/install.md) | [Nearly nothing. You connect GitHub](https://code.claude.com/docs/en/web-quickstart) | [A server, an AI and templates](https://coder.com/docs/coder-agents/getting-started) | [One command](https://opencode.ai/) |
| **How mature it is** | [Very young. Only betas are out, and whole agents have only run with stand-ins for the AI](status.md) | [Since February 2026, still at version 0.1](https://github.com/pingdotgg/t3code/releases), but with [over 100,000 stars](https://github.com/pingdotgg/t3code) | [Part of all paid plans](https://code.claude.com/docs/en/claude-code-on-the-web). Machines of your own are [a beta](https://code.claude.com/docs/en/self-hosted-environments) | [Public since 2021](https://github.com/coder/coder), with [a yearly security audit and paid support](https://coder.com/pricing) | [Over 22 million people use it each month](https://opencode.ai/), as its makers say |

## Which one fits you?

- **OpenCode on its own** if you're one person with one computer. It's one command, and nothing else has to run.
- **T3 Code** if you want one app for many kinds of agents, with [apps for iPhone and
  Android](https://github.com/pingdotgg/t3code/blob/main/docs/user/install.md#mobile-app), and a sandbox doesn't matter to you.
- **Claude Code in the cloud** if you want to set up nothing, and Claude is all you need.
- **Coder** if you set this up for a company, on any infrastructure that Terraform knows, with support and an audit log. Those two are paid,
  and its free version runs up to 5 agents at once. OpenCode Swarm is 100% free at every size, and all of it is open source.
- **OpenCode Swarm** if you work in OpenCode, want agents on computers that you have already, maybe share that compute with others, and can
  live with something young.

## Others

[Codex](https://learn.chatgpt.com/docs/environments/cloud-environments), [Grok Build](https://docs.grok.com/build/agents-window/cloud-agent)
(formerly Cursor), [GitHub
Copilot](https://docs.github.com/en/copilot/concepts/security-governance-and-network-settings/about-cloud-sandboxes) and
[Devin](https://docs.devin.ai/enterprise/deployment/overview) run agents in their makers' clouds too, with little to set up. With [Grok
Build](https://docs.grok.com/build/agents-window/cloud-agent/self-hosted),
[Copilot](https://docs.github.com/en/copilot/how-tos/copilot-on-github/customize-copilot/customize-cloud-agent/customize-the-agent-environment)
and [Devin](https://docs.devin.ai/cloud/outposts/overview), commands can also run on computers of yours, but the service itself stays with
them.

[OpenHands](https://github.com/OpenHands/OpenHands) is nearer to the swarm: you can run it on your own computers, with any AI. It is open
source, and [accounts for several people are paid](https://openhands.dev/pricing).

Something is wrong or out of date? [Tell us](https://github.com/briandilley/oc-swarm/issues), best with a link.
