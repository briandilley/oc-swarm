# Try signing in to Claude for real

The tests use a stand-in for Claude Code. Only someone with their own Claude plan can check that
the real one works the same way. It takes no agent and no session. Do both parts once, and again
after an update of Claude Code.

**Your login and the code are yours.** Don't give them to anyone, don't put them into an issue, and
don't take a picture while the link or the code is on the screen.

You need the current version of the server and the worker, and a machine that is online.

## On a computer

1. Open **AI connections** in the menu with your name, then **Sign in to Claude**.
   *You see "Before you sign in". If your machines are on several computers, you see those too.*
2. Choose only one computer if it asks, keep or change the name, and press **Continue**.
   *The first time on a computer, you see how much of Claude Code has arrived. How long that
   takes depends on its connection. Then it says "Claude Code is ready".*
3. Open **Other ways**, choose the Console account, and cancel the question.
   *It said that agents can't use such an account here.*
4. Press **Sign in with your plan**.
   *A terminal appears. Claude Code shows a long link and asks for a code. If it asks something
   else first, such as which account, answer it with the keys.*
5. Press **Open the link**.
   *A dialog shows the whole address. There is no red warning. The address starts with
   `https://claude.ai/`, `https://claude.com/` or `https://platform.claude.com/`.*
6. Press **Open**, approve at Anthropic and copy the code.
7. Reload our page before you paste.
   *The same link and question are still there.*
8. Paste the code into **Code from Claude** and press **Send**.
   *Claude Code says that it worked. A few seconds later, the page says "Signed in".*
9. Go back to **AI connections**.
   *Your plan says "Signed in". When you start a session on that machine, you can choose it.*

## On an iPhone

Sign out of the plan on the page of AI connections first, and wait until it is gone.

1. Open the same address in Safari and do steps 1 to 4.
   *Nothing is cut off at the side. The field for the code is below the terminal.*
2. Press **Open the link**, then **Open**.
   *Anthropic's page opens in a new tab, or in the Claude app.*
3. Approve, copy the code, and go back to our page.
   *It connects again within some seconds, and still asks for the code.*
4. Press long on the field, paste, and press **Send**.
   *"Signed in", as on the computer.*

## With two plans

This needs two Claude plans, such as a private one and one from work. Only real accounts can show
this, because the stand-in has no server at Anthropic.

1. Sign in to the first plan as above and call it "Private".
2. Press **Sign in to Claude** again. Choose the same computer if it asks, call this one "Work", and sign in with
   the other account.
   *Your browser may still be signed in to the first account at Anthropic. Look at the account on its
   page before you approve.*
3. Start a session with each on that machine, and send a prompt in both.
   *Both answer. At Anthropic, each account shows only its own use.*
4. Sign out of "Work".
   *It is gone from the list soon. The session with "Private" still answers.*
5. Sign in to the first account a second time, under another name, and sign out of that again.
   *"Private" still answers. If it says that its login has ended, then Anthropic ends both, and people
   have to know that before they sign out. Please write it down.*
6. If one of the plans reaches its limit, look at its session.
   *It says until when, and offers no other Claude plan. Sessions with the other plan go on.*

## On two computers

This needs machines on two computers.

1. Press **Sign in to Claude**, leave both computers chosen, and sign in on the first one.
   *It says "Signed in", with **Go on with** and the name of the other one. That one may already be ready.*
2. Go on, and sign in there with the same account.
   *It asks whether that was the same account. After **Yes**, it says that you are signed in on all your computers.*
3. Start a session on each, and send a prompt in both.
   *Both answer.*
4. Sign out on the second computer only.
   *The session on the first one still answers. If it says that its login has ended, then Anthropic ends both. Please write it down.*

## Also worth a look

- Start again and press **Cancel** in the middle. *The plan is gone from the list soon.*
- Paste a wrong code. *You see what Claude Code says about it, and can start again.*
- When a login has ended, press **Sign in** next to that plan and use the same account again. *It is
  signed in, and its sessions go on where they were.*

## If something is different

Write down the step, what you saw instead, and the version of Claude Code that the page or the
worker's log names. Useful are the words around the link and the question, but not the link itself,
the code, or a picture of them.
