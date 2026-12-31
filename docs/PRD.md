# PRD: Sabot, an open-source terminal client

Sabot is a free, Apache-2.0 terminal client in Rust and GPUI for SSH, Telnet, serial and local shells. It should feel instant, and also work with old devices. Version 1 has 100 features in four milestones, each traced by ID to the [feature list](features.csv).

## Problem and users

People who look after many devices need more than a plain terminal: a session manager, saved commands, keyword highlighting and logging. We want all of that in one open-source app, without slowing the terminal down.

Old equipment is a second problem. [OpenSSH 10.0](https://openssh.com/txt/release-10.0) removed DSA support, so the SSH client built into newer systems can no longer reach some older devices.

**Primary user:** anyone who works on many devices from a terminal, such as a network engineer with dozens to thousands of them over SSH, Telnet, serial and TL1.

**Secondary user:** a server administrator who wants a fast terminal with good session management. When the two conflict, the person with many devices wins.

## Goals

Version 1 succeeds when someone can use it for all their terminal work for a full week without needing another client, and notice the speed.

The numbers below are proposed targets. Milestone 3 measures the finished app on a real desktop once highlighting and logging exist, then confirms or changes them. Until then, automated checks catch changes that make the app slower.

| Measure | Proposed target | How we test it |
| --- | --- | --- |
| Typing delay added by the app | Under 10 ms for 95% of keypresses | Local echo test, 120 Hz screen |
| Smoothness during heavy output | 99% of frames under 16.7 ms | Large log printed with highlighting and logging on |
| Output speed | A target is set in milestone 3 | Large file, fixed window size, real desktop |
| Memory for a full 128,000-line tab | Under 650 MB | 200-column lines, checked by an automated test |
| Idle load | Under 1% CPU with 50 open sessions | Sessions connected, no output |
| Moving in from another client | Sessions and folders imported in under 5 minutes | Real session export |

**Principles**

- Common tasks first. A rarely used feature needs a strong reason to get in.
- Nothing slows the terminal. Highlighting, logging and searching never block drawing or typing.
- Safe by default, with old algorithms available when a device needs them.

## Release plan

Each milestone ends with something we can use. There are no dates, because this is a spare-time project. BUILD_PLAN.md lists the tasks.

| Milestone | What it delivers | Done when | Features |
| --- | --- | --- | --- |
| **M0: Prove it** | A fast local terminal on Windows, macOS and Linux, plus a test of the terminal engine | The local terminal works, and speed checks run on every pull request | 7 |
| **M1: Usable terminal** | SSH, Telnet and serial with copy, paste, find and logging | Joe uses it for daily logins without saved sessions | 46 |
| **M2: Daily driver** | Session manager, session templates, credentials, jump hosts, logon steps, import | Joe works from it for a week | 29 |
| **M3: Complete client** | Highlighting, button bar, file browser, movable layout | Speed targets are confirmed; someone new moves over and stays; public v1 release | 18 |

**Features by milestone**

IDs match the [feature list](features.csv).

| Milestone | Feature IDs |
| --- | --- |
| M0 | TERM-01, 08, 09, 17 · PROT-05 · APP-01 · AUTO-02 |
| M1 | TERM-02, 10, 15, 16, 19, 20, 23, 24 · SSH-01, 03, 04, 05, 09, 10, 11, 14, 15, 26 · PROT-01, 03, 10 · CONN-01, 16 · UI-01, 05, 08, 09, 10, 11, 13 · EDIT-01, 02, 04, 05, 07, 12, 13, 14 · CMD-03, 04, 05 · LOG-01, 09 · APP-02, 06, 13 |
| M2 | CONN-02, 03, 04, 05, 08, 12, 17 · SESS-01, 02, 03, 04, 06, 08, 09, 10, 12, 13 · UI-02, 03, 06, 15, 17, 18 · SSH-19 · AUTO-03, 04 · LOG-02, 04, 10 |
| M3 | EDIT-08, 09 · CMD-01, 06, 07, 08, 09, 10, 11 · SESS-07 · UI-22 · FILE-01, 02, 06, 11, 12 · SSH-20 · APP-08 |

## How we build it

Joe builds this with Claude Code, reviews the changes, and tests on real devices.

- **Small tasks.** Each milestone is split into tasks that end with a test proving they work.
- **Recorded devices.** Sessions are recorded with passwords and addresses removed, then replayed as automated tests. Most work then needs no live device.
- **Speed checks.** Output, typing and drawing are timed on every pull request, so a clear slowdown is caught when it is introduced.
- **Security review.** Someone else reviews login, host key and credential code before the public release.

## Key requirements

These are the areas that decide whether people switch. The feature list covers the rest.

### Terminal

- One xterm-class emulation covers xterm and VT100 to VT320. Each session can change the terminal name it reports.
- Scrollback holds up to 128,000 lines per tab, with a visible memory limit setting.
- Find works across the whole scrollback, with regex.
- UTF-8 and double-width characters display correctly. Right-to-left text is not required in v1.

### SSH and old devices

- Modern algorithms are the default. Old ones are off until turned on for a session or folder.
- Supported old algorithms: SHA-1 key exchange (group 1, group 14 and group exchange), AES-CBC and 3DES ciphers, SHA-1 MACs, and RSA/SHA-1 and DSA host keys. This is what russh supports. MD5 and 96-bit MACs are not included.
- If a device offers only old algorithms, the app names them and offers to allow them for that session.
- A changed host key stops the connection and explains why.
- A connection log shows each negotiation step.

### Telnet, serial and TL1

- Telnet works on any port, including devices that skip Telnet negotiation.
- Serial supports baud rate, data bits, parity, stop bits, flow control and break.
- TL1 is a command language that runs inside Telnet, SSH or a serial console. It works over all three. Port, local echo, line endings, highlights and button set are ordinary session settings, so a folder of devices sets them once. For a device that isn’t saved, a session template does the same.
- Anti-idle uses the protocol’s no-op by default, so it never types into a half-finished command.

### Sessions and credentials

- Sessions sit in a filterable tree of nested folders and inherit settings from their folder.
- Quick Connect reaches a device that isn’t saved: paste an address, pick a session template and connect. A template is a session without an address, so it can hold any session setting, including logon steps.
- Import accepts CSV device lists and session exports from other clients.
- Credentials are named and shared, so one password change updates every session that uses them.
- Secrets are stored in the operating system’s keychain, never in the settings files.
- Jump hosts can be chained.
- Login works wherever the device asks for it: while SSH connects, after it has connected, or both with different logins. TL1 devices usually ask afterwards, with `ACT-USER`, and some other devices do too.
- Logon steps handle a login after connecting. They wait for text and reply, and work with devices that show no prompt.

### Highlighting, commands and pasting

- Highlight lists use words or regex, with color, bold and reverse. Starter lists cover interface states, errors and TL1 replies.
- Buttons, keys and saved commands share one library. A command can include returns, tabs and pauses, and can ask for a value before it is sent.
- Buttons come in named sets, and the set shown follows the terminal in use. A button can also open a list of commands, ask before sending, and have a color.
- Buttons also run app actions, such as reconnect all, close disconnected tabs and send break. An action on many sessions shows how many it affects.
- The command window sends to the active session, all sessions, visible sessions or a chosen tab group, and shows the target count before sending.
- Pasting several lines shows a preview. Delays per line and per character are set per session.

### Files

The file browser opens beside the terminal when you log in over SSH.

- A file panel shows the remote folder tree over the existing SSH connection, with no second login.
- The panel opens only if the device supports file transfer. If it doesn’t, the terminal keeps working and shows no error popup.
- Files can be dragged in both directions between the panel and the computer, with progress, cancel and an overwrite prompt.
- Users can rename, delete and create folders.
- A saved session can open straight into the file browser, without a terminal.
- SFTP is tried first. If the device has only SCP, the app uses SCP. SCP cannot list folders itself, so browsing works only where the device also accepts shell commands. Otherwise the user types the path.
- Transfers never slow down typing in the terminal.

### Logging

- Logs start by hand or on connect, with session name, host, date and time available in the file name.
- Every line can carry a timestamp.
- Passwords the app sends, and passwords inside ACT-USER commands, are masked in logs, saved output and command history.
- The output a tab already holds can be saved as text without logging turned on, or every tab at once into one zip.

### Layout

- Panels can be dragged, snapped and resized on the real interface.
- A layout lock prevents accidental moves.
- The app restores the last layout and tabs at startup, and layouts can be saved by name.

## Architecture

The session engine is separate from the interface from the first milestone. That keeps the terminal responsive, and lets the workflow builder and Python arrive later without a rewrite.

```mermaid
flowchart TD
  UI["Tabs, panels, buttons<br/>GPUI and GPUI Kit"] --> API
  WF["Workflow builder<br/>after v1"] -.-> API
  PY["Python scripts<br/>after v1"] -.-> API
  API["Command API<br/>connect, send, wait for text, transfer, disconnect"] --> ENG
  subgraph ENG["Session engine: runs without a window"]
    T["Terminal engine<br/>alacritty_terminal, swappable"]
    X["Expect engine<br/>prompts, timeouts, TL1 tags"]
    L["Log writer<br/>separate thread, masks passwords"]
  end
  ENG --> PR["Protocols<br/>SSH (russh), Telnet, serial, local shell"]
  ENG --> ST["Storage<br/>text files for sessions, OS keychain for secrets"]
```

Tabs, panels, buttons · GPUI and GPUI Kit\
Workflow builder · After v1\
Python scripts · After v1\
Command API · Connect, send, wait for text, transfer, disconnect\
Session engine · Runs without a window, so later automation can use devices that have no open tab\
Terminal engine · alacritty\_terminal, · behind a swappable layer\
Expect engine · Prompts, timeouts · and TL1 reply tags\
Log writer · Separate thread, · masks passwords\
Protocols · SSH (russh), Telnet, serial, local shell\
Storage · Text files for sessions, OS keychain for secrets

| Part | Choice | Why |
| --- | --- | --- |
| Interface | [GPUI](https://github.com/zed-industries/gpui) | GPU-drawn, Rust, runs on all three platforms |
| Movable panels | [GPUI Kit dock](https://gpui-kit.com/component/dock/) | Ready-made dragging, splits and saved layouts |
| Terminal engine | alacritty\_terminal | Mature, pure Rust, Apache-2.0; Zed’s terminal uses it too |
| SSH | [russh](https://github.com/Eugeny/russh) | Pure Rust, with old algorithms available when switched on |
| License | Apache-2.0 | Matches GPUI and alacritty\_terminal; easy for companies to adopt |

We write our own terminal display in GPUI. [Zed’s terminal code](https://github.com/zed-industries/zed/blob/main/crates/terminal/Cargo.toml) is GPL-3.0, so we do not copy from it.

## After v1

46 features are planned for later. The largest is automation, in this order:

1. **Python scripting.** Scripts use the same command API as buttons and logon steps.
2. **Visual workflow builder.** Users connect steps in a graph: connect, send, wait for text, parse, branch, loop, transfer a file, notify and disconnect. It runs against saved devices, connected or not.
3. **TL1 step.** It fills in the command tag, waits for the matching reply, and branches on COMPLD, PRTL or DENY.

Workflows that change many devices need a preview, a limit on how many run at once, stop-on-error, and a saved record of each run.

Other later items include a file panel that follows the terminal’s folder, editing remote files in place, agent forwarding, SOCKS forwarding, proxies, Xmodem, a TFTP server and accessibility support.

## Not building

Some features are left out because they are rare, obsolete or a separate product. The main ones:

- **Old protocols and terminals:** SSH1, Rlogin, modem dialing, TN3270, Wyse, TVI and SCO
- **Specialist security:** smart cards, Kerberos and FIPS mode
- **Separate products:** RDP and a mobile app
- **Older automation:** VBScript, JScript and PerlScript

## Risks

| Risk | Why it matters | What we do |
| --- | --- | --- |
| Old devices refuse our SSH | russh has no MD5 or 96-bit MACs. What it does have should be enough, but no old device has been tested | Test with an old device in task 1.3. If one needs more, add it to russh or keep a patched copy |
| Scrollback uses too much memory | [One project](https://github.com/DavidDudson/overbridge/issues/1060) reports 48 MB per 10,000 lines at 200 columns, or about 600 MB for 128,000 | We measured 621 MB and raised the target to 650 MB (decision 15), because several full tabs at once are unlikely. If that proves wrong, compress old lines or keep fewer |
| GPUI changes under us | It is [pre-1.0](https://github.com/zed-industries/gpui), and its API can break | Pin versions; update on our schedule, not every release |
| Linux window problems | [A December 2026 report](https://theterminal.space/software/gpui-standalone-repo-0-3-0-zed-delta) lists open windowing, clipboard and Wayland bugs | Test on X11 and Wayland from M0 |
| Highlighting slows output | It checks every line against many patterns | Match only visible lines, away from the drawing thread |
| GPL code slips in | It could force a license change | Automatic license check on every build |
| v1 is too big | 100 features is a lot for one person, even with Claude Code | Release each milestone; move features to later rather than delay |
| Everything depends on Joe | There is one developer and one reviewer | Automated tests from recorded sessions; invite testers after M2 |

## Open questions

- [ ] Do we collect any usage data? The suggestion is none in v1.

## Sources

- [Cisco's TL1 guide](https://www.cisco.com/c/en/us/td/docs/optical/15000r4_6/tl1/454sonet/beginners/guide/tleasy01.html), used for TL1 behavior; other vendors may differ
- [OpenSSH 10.0 release notes](https://openssh.com/txt/release-10.0)
- [russh algorithm list](https://github.com/Eugeny/russh)
