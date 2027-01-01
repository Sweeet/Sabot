# Build plan

Work goes one task at a time, with no fixed dates. Each task ends with a check, so it is always clear what works and what is next.

## Documents in the repository

The PRD says what to build and why. Each milestone also gets a short spec that says how, written just before that milestone starts. A full spec now would be out of date after M0, because M0 decides the terminal engine.

| File | What it holds | When it is written |
| --- | --- | --- |
| `CLAUDE.md` | Commands, rules and traps that Claude Code can’t work out from the code. Kept short, because it loads every session | First session |
| `docs/PRD.md` | What we are building and why | Now |
| `docs/features.csv` | The feature list, for looking up IDs | Now |
| `docs/BUILD_PLAN.md` | This file, with a status for each task | Now |
| `docs/specs/M0.md`, then `M1.md` and so on | How one milestone works: design, edge cases, tests | At the start of each milestone |
| `docs/decisions.md` | One paragraph per big choice, with the reason | As choices are made |
| `docs/BETA_TESTS.md` | Hands-on tests on real gear, to hand to beta testers | Added to as features are built |

**For each task**

1. Start a fresh session and name the task number.
2. Claude Code reads the milestone spec, then builds and tests the task.
3. Commit, set the task's Status, and clear the session.
4. The “Done when” result is checked by hand when it suits, and then the task is `Done`.

**Status** is `To do`, `In progress`, `Built` (it works and the automated checks pass), `Done` (also tried by hand) or `Dropped`. A built task holds nothing up. What is left to try is in [BETA_TESTS.md](BETA_TESTS.md).

## M0: Prove it

The riskiest questions come first, so a bad answer changes the plan before much is built.

| Task | What to build | Features | Done when | Status |
| --- | --- | --- | --- | --- |
| 0.1 | Project setup: Rust workspace, automated builds, license check, empty GPUI window | APP-01 | The window opens on Windows, macOS and Linux, and a GPL dependency fails the build | Done |
| 0.2 | Small command-line tool that logs in over SSH with old algorithms | Tests SSH-26 | Not needed: we use what russh supports, and 1.3 is the first test on an old device (decision 12) | Dropped |
| 0.3 | Compare alacritty\_terminal with libghostty-vt on the same recorded output | Tests TERM-17 | Speed and memory at 128,000 lines are written down, and one engine is chosen | Done |
| 0.4 | Check that GPUI can do movable panels and drag files out to the desktop | Tests UI-22, FILE-02 | A yes or no for each platform | Done |
| 0.5 | Session engine that runs a local shell with no window | AUTO-02, PROT-05 | An automated test runs a command and reads the result without opening a window | Done |
| 0.6 | Terminal display in GPUI: text, colors, cursor, typing | TERM-01, 08, 09 | vim, htop and tmux look and behave correctly | Done |
| 0.7 | Scrollback with a memory limit of 650 MB for a full 200-column tab (decision 15) | TERM-17 | 128,000 lines scroll smoothly within the agreed limit | Done |
| 0.8 | A few automated speed checks. The manual speed test moved to 3.11 (decision 16) | Goals in the PRD | A change that clearly slows output, typing or drawing fails the build | Done |

## M1: Usable terminal

| Task | What to build | Features | Done when | Status |
| --- | --- | --- | --- | --- |
| 1.1 | SSH login with password and prompts, and host key checks | SSH-01, 03, 09, 14 | Login works, and a changed host key stops the connection | Built |
| 1.2 | SSH keys and agent | SSH-04, 05, 15 | Login works with an OpenSSH key, a PPK key and an agent | Built |
| 1.3 | Old algorithms per session, with a connection log | SSH-10, 11, 26 · APP-13 | A login to an old device works, and a failed login says why | Built |
| 1.4 | Telnet on any port, IPv6, local echo | PROT-01, 10 · TERM-20 | A TL1 login works on a port that doesn’t echo | Built |
| 1.5 | Serial and send break | PROT-03 · EDIT-13 | A console cable session works, and break reaches the device | Built |
| 1.6 | Quick Connect with a choice of local shells, tabs with status, anti-idle | CONN-01, 16 · UI-01, 05 · PROT-05 | Command Prompt, PowerShell and WSL each open in a tab. Keeping ten tabs connected moved to beta test 401 | Done |
| 1.7 | Copy, paste, paste preview and delays | EDIT-01, 02, 04, 05, 14 | A 500-line config pastes into a serial console with nothing lost | Built |
| 1.8 | Find and clear | EDIT-07, 12 | A regex search covers 128,000 lines without freezing | Built |
| 1.9 | Terminal details: VT keys, resize, Unicode, bell | TERM-02, 10, 15, 16, 19, 23, 24 · CMD-03, 04, 05 | A standard terminal test suite passes, and known gaps are listed | Built |
| 1.10 | Colors, fonts, zoom, dark mode, settings file, Wayland | UI-08, 09, 10, 11, 13 · APP-02, 06 | Settings survive a restart and are readable as text | Built |
| 1.11 | Session logging with password masking | LOG-01, 09 | A TL1 login appears in the log without its password | Built |
| 1.12 | Shorter, better-looking SSH error messages | SSH-01 · APP-13 | Each message says in a line or two what went wrong and what to do, with the details left to the connection log | Built |

## M2: Daily driver

[specs/M2.md](specs/M2.md) says which tasks need each other and which can be built side by side.

| Task | What to build | Features | Done when | Status |
| --- | --- | --- | --- | --- |
| 2.1 | Command API and expect engine | AUTO-03, 04 | Tests match a normal prompt and a TL1 reply by its tag | To do |
| 2.2 | Session tree with folders, filter, notes and clone | SESS-01, 02, 09, 10 | 1,000 sessions filter instantly | In progress |
| 2.3 | Settings inherited from folders, and bulk edit | SESS-03, 04 | One folder change updates every session under it | To do |
| 2.4 | Shared credentials in the system keychain | CONN-03, 04, 05 · SSH-19 | No secret appears in any settings file | To do |
| 2.5 | Logon steps, including a login after SSH has connected, and chained jump hosts | CONN-08, 12 | Enable login works automatically through two jump hosts, and a TL1 device that asks for its login after SSH connects is logged in automatically | To do |
| 2.6 | Connect bar and auto reconnect | CONN-02, 17 | A session comes back after the device reboots | To do |
| 2.7 | Import and export | SESS-12, 13 | A real export from another client comes in with folders intact | To do |
| 2.8 | Colors that mark production systems | SESS-08 · UI-06 | A production tab is obvious at a glance | To do |
| 2.9 | Splits, tab groups and their menus, "all" actions, status bar, hiding panels, full screen ([DESIGN.md](DESIGN.md#app-actions)) | UI-02, 03, 15, 17, 18 · SESS-06 | Two devices sit side by side, and every tab that dropped reconnects in one click | To do |
| 2.10 | Log file names and timestamps, and saving the output of one or all tabs | LOG-02, 04, 10 | Each session logs to its own dated file, and all tabs save into one zip with no TL1 login password in it | Built |
| 2.11 | Session templates, picked in Quick Connect, whose form keeps only the basics ([DESIGN.md](DESIGN.md#session-templates)). Needs 2.2 to 2.5 | SESS-03 · CONN-01 | Joe pastes the address of an unsaved device, picks a TL1 template and gets logged in, then does the same for a router with another template. The form shows only the basics | To do |

## M3: Complete client

| Task | What to build | Features | Done when | Status |
| --- | --- | --- | --- | --- |
| 3.1 | Keyword highlighting and links | EDIT-08, 09 | The speed checks still pass with 50 patterns on | To do |
| 3.2 | Shared command library, key mapping, and the button bar with sets, lists, colors and app actions ([DESIGN.md](DESIGN.md#button-bar)) | CMD-01, 06, 07, 08, 09 | One saved command works from a button and a key, the button set changes with the terminal, and a button can reconnect a session | To do |
| 3.3 | Command window that sends to many sessions | CMD-10, 11 | The target count shows before anything is sent | To do |
| 3.4 | TL1 profile | PROT-11 | Not needed: devices get the same settings from their folder (decision 19) | Dropped |
| 3.5 | File browser beside the terminal | FILE-01, 02, 11 | Files drag both ways, or a Download button covers what GPUI can’t do | To do |
| 3.6 | SCP fallback | FILE-12 | A file copies to a device that has no SFTP | To do |
| 3.7 | Send a text file as typed input | FILE-06 | A config file loads with the session’s paste delays | To do |
| 3.8 | Movable layout, lock and saved layouts | UI-22 · SESS-07 | The layout and tabs return after a restart | To do |
| 3.9 | Port forwarding | SSH-20 | A device’s web page opens through a jump host | To do |
| 3.10 | Installers, update check, outside security review | APP-08 | The public v1 release is out | To do |
| 3.11 | Manual speed test on a real desktop, before the release in 3.10 | Goals in the PRD | Results are in the repo, and the PRD targets are confirmed or changed | To do |
