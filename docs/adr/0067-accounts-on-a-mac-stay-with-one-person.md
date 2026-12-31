# Accounts on a Mac stay with one person

On Linux, a sandbox directly on a host has an account of its own, and deleting the sandbox deletes that account
([ADR 0054](0054-sandboxes-directly-on-a-host-have-an-account-each.md)). We wanted the same on Macs, for agents that need Xcode. It
doesn't work there.

**So on a Mac, an account is made once and emptied after each sandbox. It is only ever used again for the same person.** Two
sandboxes that exist at the same time still never share one. The program with root rights has made, started, stopped and emptied
such accounts on a Mac. It does that for sandboxes, and still refuses it for agents.

## What we tried

With scripts that launchd ran as root, on one Mac with Apple silicon and macOS 15.6.1, while its owner was signed in:

- **Making accounts works,** and so does using them without anybody signing in to them. An app was compiled there, ran in a simulator, and
  passed a test. Two accounts did that at the same time.
- **Deleting an account doesn't work.** macOS wants the permission "Full Disk Access" for it, also from root, and a program in the
  background has nobody to ask. The home folder can't be deleted either.
- **An account can be emptied, except for some folders.** The project, keychain, simulators and builds were gone. Eight
  folders in `Library` stayed, and four in the account's temporary folder. Apple's services make them.
- **Xcode makes more of them.** After its version 26.3 had installed its own parts of the system and `xcodebuild` had run, there were eight
  more in `Library`. Two of these are files.
- **Root can empty an account alone.** The same things stayed as when the account had emptied itself first.
- **Nobody can check that what stays is empty,** because macOS doesn't even let root look into some of these folders.
- **An emptied account works again.** It built and tested the app a second time.
- **Any folder that a program makes in `Library/Containers` stays,** even an empty one. Every app with Apple's App Sandbox gets one there, but we haven't run one.
- **The program with root rights did what it should,** also when it was ended in the middle of deleting. It refused the account of somebody
  else, and one more than the limit. In three rounds it ended programs that kept replacing themselves, within 1 to 5 seconds.
  It never used the account again in which it found something unknown.
- **It starts sandboxes, and none of them has any rights of root.** One couldn't become root or join root's group, change its programs, raise
  its limit for programs, or read files of the other account. Our real helper ran in one. The person's next sandbox worked and found nothing
  of the one before.
- **Nothing goes on after a sandbox ends.** That was so when the worker left, when the helper ended by itself or was halted, when programs
  fought back, and when the worker started the sandbox again at the same moment.
- **If root ends the program that waits for the end, the sandbox goes on.** launchd doesn't end it, although we expected that. So the worker
  looks for accounts in which something still runs, and the next one did see such a sandbox and stopped it.
- **It measures how much an account takes on disk.** That failed twice, because macOS lets root list some folders, but not look at what is
  in there. Now it says the same as `du`.
- **It deletes locked files, folders and pipes, but not a locked link,** because it only unlocks what it can open. Such an account isn't
  used again. The file of root that the link led to stayed locked.
- **The worker and the program with root rights work together.** The worker made a sandbox in half a second, ran commands in it, measured it,
  stopped it, started it again and deleted it.
- **Disk images close with the programs that opened them.** Two were gone right after the sandbox had stopped, before it was deleted.
- **Apple's `rm` can be led somewhere else.** While it deleted a folder that others can write to, we kept putting a link in the place of the
  folders in there. In four of five rounds it then deleted everything where the link led. As root, that would be other people's files. So the
  program doesn't use `rm`. In folders for everybody, it also leaves what isn't the account's own. With root rights, it deleted such a
  folder while we put a link into it 751 times. Nothing was deleted where the links led.

## What Xcode does there

With Xcode 26.3 and its simulator for iOS 26.2, in one such account that nobody had signed in to:

- **It builds and tests an app.** `xcodebuild` built a small one with an icon, a picture, a color and a storyboard, for a simulator and for an iPhone
  without signing. A unit test passed, and so did a test that taps through the app.
- **It needs the simulator that belongs to it.** Without that, it refuses every build for iPhones. Another build with the same version number
  doesn't count.
- **Signing needs a security session of its own.** In the session of root, `codesign` didn't find the key in the account's keychain. So launchd gives
  each connection to the program one, with `SessionCreate`. Two connections at the same time got different ones. The background domain
  of the account also works, but the program would then lose sight of the helper, and macOS starts more there.
- **The keychain is locked after each start,** and opens with its password.
- **It takes a lot of the Mac.** One test at a time in a simulator got the load of a Mac with 20 cores to 29, with a virtual machine running beside it.

## Why only for the same person

We don't know whether a program can hide something in the folders that stay. If it can, the next sandbox in that account could
find a login of the one before, or something that was put there to mislead its agent. With one person for each account, that never
comes from or goes to somebody else.

**It can still get from one project of a person to another.** On Linux, separate accounts prevent that. The page has to say so
before somebody turns this on for a Mac.

## What follows for the program with root rights

- It has to know whose sandbox it makes. So on a Mac, `make` gets the person's ID as well, and the record of an account keeps it for good.
  The program itself refuses an account of somebody else, and doesn't leave that to the worker.
- That ID has to be different on every server. If the host joins another one, nobody there gets an account from before.
- Deleting a sandbox ends all programs of the account, unmounts the disk images that it left, and then has root empty its places. That
  includes what it left in `/tmp`, `/var/tmp` and `/Users/Shared`. Simulators leave files in the first two.
- **If anything stays apart from the folders that we know, the account isn't used again.** The same goes for one that couldn't be emptied
  completely because something stopped it, until that has been repeated.
- Numbers are still never given to a second account.

## Consequences

- A person has as many accounts on a Mac as they ever had sandboxes there at the same time. The administrator's limit counts all of
  them, also the empty ones.
- When somebody leaves the swarm, their accounts are emptied but stay, and count until an administrator removes them.
- **Only a person can remove the accounts,** in Terminal on that Mac. The guide for removing a host has to have these commands. We
  haven't tried them yet.
- The page can't say that a sandbox on a Mac was deleted completely.
- **Whoever runs a Mac app with the App Sandbox uses up the account,** because that app's folder stays. We could have allowed
  these folders, but nobody can check what is in them. An app for iPhones in a simulator left none.
- Used-up accounts count until an administrator removes them. So `check` says how many there are, and the page of the host shows that
  before the limit is reached. Once an account is gone from macOS, the program forgets it by itself.
- **Several people can share a Mac, also at the same time.** The project's owner decided that. We don't say that Apple's
  [license](https://www.apple.com/legal/sla/docs/macOSSequoia.pdf) allows it, so whoever runs a Mac as a host has to check that for
  themselves. Section 2B lets a company or school share a Mac between several people. But 2J says that "only one user may use the
  Apple Software at a time", with exceptions, and 2I excludes "time-sharing", also within an organization. The license for macOS
  26 says the same.

## What we decided against

- **Full Disk Access for the program with root rights.** An administrator could give it, but then the program could read
  everything that the Mac's owner has, such as mail and backups. It is meant to be able to do little.
- **Accounts that anybody gets next.** Fewer would be needed, but we can't promise that they are empty.
- **One account for all sandboxes of a person.** Those that run at the same time could then read each other's files and end each
  other's programs.
- **A new account for each sandbox, never used again.** It is the cleanest, but accounts would pile up until an administrator
  removes them by hand.
- **A virtual machine with macOS for each sandbox.** It keeps more apart and can be deleted completely. But Apple's license allows only two on
  a Mac (section 2B), and each needs its own macOS and Xcode. It stays possible as another backend.

## Still open

- Installing it as the guide will say, with its own settings and folders. So far, only a copy with other paths and two fixed accounts ran.
- Whether everything still fits after the Mac restarts, or while it runs out of memory.
- Running an app with Apple's App Sandbox, and removing accounts by hand.
- Whether simulators also work after a restart, before anybody signs in at the screen.
- Signing with a certificate from Apple, and a real iPhone.
- Whether other versions of macOS and Xcode leave the same folders. The list has to be checked for each one.
