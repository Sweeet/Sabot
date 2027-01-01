# Design guide

How the app should look. Joe chose this from mockups on 2026-12-31 as good enough to start from, and expects to refine it. Update this guide when the look changes.

![The window, with sessions and files on the left and three terminals](images/look.png)

The picture is a mockup with made-up devices, not the app.

## Rules

1. **The terminals come first.** Everything else stays small and can be hidden. Think twice before adding a bar, a heading or padding.
2. **The terminal area always has a clearly different background** from the rest of the window, in every theme.
3. **The app and the terminal have separate themes.** The terminal theme starts as "Match app theme" and can be changed for everything or for one connection.
4. **Flat, edge to edge.** Panels meet at a 1 px line. No floating cards, shadows or gaps.
5. **Terminal font ligatures are off.** With them on, JetBrains Mono joins the `::` in TL1 commands.

## Layout

The layout follows VS Code.

| Part | What it holds |
| --- | --- |
| Title bar | Menus, a centered box to find a session or type an address, layout buttons, window buttons |
| Icon strip | Sessions, search, saved commands, logs. Credentials and settings at the bottom. Clicking the current icon hides the panels on the left |
| Sidebar | Panels that fold: Sessions, Templates, Files, Port forwards, Commands. Sessions takes the free height, and folded ones sit at the bottom. See [Moving panels](#moving-panels) |
| Terminals | Splits, each with its own tabs. A blue line marks the tab you are typing in |
| Button bar | Saved commands, under the terminals. See [Button bar](#button-bar) |
| Status bar | Full width. Connection time and layout lock on the left. Protocol, address, logging, terminal type, size and encoding of the current terminal on the right |

Left out on purpose:

- **No path row above the terminal.** The tab has the name and the status bar has the address.
- **No connection status in the session list.** Rows show the name and how you connect: SSH, Telnet or Serial. TL1 runs over SSH or Telnet, so it is never a label there. Tabs still show status (task 1.6).

## Sessions in the sidebar

Built in task 2.2.

- **Filter:** always above the tree. Ctrl+Shift+E (Shift+Cmd+E on macOS) goes there from anywhere, Up and Down choose a row, and Enter connects. Escape clears the filter, and then goes back to the terminal.
- **Mouse:** a click on a folder opens it, and a double click on a session connects. Everything else is in the right-click menu. Dragging moves a session or folder.
- **Keys in the tree:** arrows, Enter, F2 to rename and Delete. Typing a letter starts the filter.
- **Pointing at a session** shows its address and notes.
- **Deleting** asks at the bottom of the sidebar, and says how many sessions go with a folder.
- **The editor** is the Quick Connect form with a name, a folder and notes. A click beside it doesn't close it. See [Settings from folders](#settings-from-folders).
- **Several rows:** Ctrl (Cmd on macOS) with a click adds or removes one, Shift with a click or the arrows makes a range, and Ctrl+A takes every row in view. They can be edited, dragged and deleted together.
- **Import and export:** the "…" beside the heading has both for all sessions, and a folder's right-click menu has them for that folder. Dropping a file on the list imports it. The import shows first what comes in, what doesn't and why.
- **Icon strip:** it has Sessions, Files, saved commands, credentials and the settings so far. The others come with their tasks.
- **More sections:** `workspace/panels.rs` stacks and folds them. The first open one and the tall ones, such as Files, share the free height. Each other open one is 200 high.

## Files

Built in task 3.5. They are in the sidebar for the tab in use, or fill a tab that was opened without a terminal.

- **Header:** up, refresh, and a "..." menu with upload, new folder, hidden files and the download folder. In a tab of its own, these are left of the path.
- **Path:** below the header. It can be typed over, also with `~` or from the folder that is shown.
- **Rows:** folders first, with a blue icon. The size is on the right, and a tab of its own also shows when a file changed. Pointing at a row shows the exact size and time.
- **Mouse:** a double click opens a folder or downloads a file. Shift and Ctrl (Cmd on macOS) select several. Everything else is in the right-click menu. Files dropped on the list or on a folder are uploaded.
- **Keys:** arrows, Enter, Backspace for up, F2 to rename, Delete, F5 to refresh, and Escape for the terminal. A letter goes to the next name that starts with it.
- **Transfers** are at the bottom, with a 4 high bar, the amount, the speed and Cancel. Questions about files that are there already come up in the same place.
- **Nothing to show** is one quiet line that says why.

## Settings from folders

Built in task 2.3. A session, a folder and several sessions are edited in the same form, with the pages Connection, Logon and Terminal.

- **A row that is set here** has an accent dot before its name and an arrow at the right end that goes back to the folder's value.
- **A row that isn't** shows the value it gets and where from. A field says so in quiet text, such as "2222, from Lab". The chosen button has a quiet outline instead of the accent, with "from Lab" beside it. A built-in default has no "from".
- **"Several values"** is shown where the selected sessions differ. Only rows that are touched are changed.
- **The numbers are in words:** "Edit folder with 12 sessions" in the title, and "Change 12 sessions" on the button.
- **The title and the buttons stay in view** when the rows have to scroll.

## Marked sessions

Built in task 2.8. A color, mostly set on a folder, shows that a session is special, such as a production system.

- **Sign:** a filled triangle for red, orange and yellow, and a filled flag for green, teal, blue, purple and pink. Many people can't tell red from green, so the shape says which ones warn.
- **Session list:** the sign is before the name, 11 wide. Folders have it after their arrow.
- **Tab:** the sign is after the connection mark. The color is mixed into the background, 34% in the tab on screen and 20% in the others. The blue line of the tab in use stays.
- **Terminal:** a 2 px line in the full color, inside the padding. It also goes around strips along the bottom, and around files that fill a tab.
- **In the editor,** "Mark" is the first row of the Terminal page, with a button for each sign. The name of the chosen color is below.
- **Colors:** red `#f4515f`, orange `#f58b3c`, yellow `#e6c445`, green `#56c271`, teal `#35c2c2`, blue `#5b93f5`, purple `#a678f0`, pink `#ee7cc4`. A test checks that text on every tint is readable.

## Credentials

Built in task 2.4. The key in the icon strip opens a panel where the settings open.

- **The list** has a row for each credential, with its user name or "Key passphrase", and Edit and Delete.
- **A saved password is never shown again.** When editing, an empty field says "Unchanged".
- **Deleting** asks in the same place, and says how many sessions use the credential.
- **One quiet line at the bottom** says where passwords are kept.
- **In Quick Connect and the session editor,** "Credential" is a menu under the user name. If the credential has its own user name, the line there says that it is used instead.
- **The login question** says when a saved password didn't work. "Keep this password until Sabot closes" is a check box under the field, off at first.

## Jump hosts and logon steps

Built in task 2.5.

- **"Jump host"** is a row on the Connection page, for SSH and Telnet. It opens a box in the same place that finds saved SSH sessions while you type. Its first row is "None".
- **The Logon page** has a row for each step, with what to wait for, what to send, and how long to wait. A step that sends a user name or password also has a menu: the session's credential, "Ask me", or a saved credential.
- **"Enable login" and "TL1 login"** add their steps after the ones that are there. What can be typed in a step is explained in one place under them.
- **When steps stop,** a note at the top right of the terminal says at which step and why. The terminal stays usable, and the note goes away with Dismiss.
- **When a step needs a password** that isn't saved, the question is the same form as for a login, with "Send" and "Stop the steps".
- **Questions for a jump host** name it in their title.

## Port forwards in the sidebar

Built in task 3.9. The section shows the forwards of the tab on screen.

- **A row** has a mark, the port, an arrow and the target. The arrow points right when this computer listens, and left when the device does. The number at the right is how many connections are open.
- **The mark** is filled green when the port is ready, hollow yellow while it starts, hollow red when it failed and hollow gray while the session isn't connected.
- **A problem** is in red below its row.
- **Double click** opens the browser, if the target's port is one that web pages use. The right-click menu also copies the address, tries again and removes.
- **"+"** opens the form in the same place as Quick Connect. Its target field also takes the address of a web page.

## The box in the title bar

Built in task 2.6. It finds saved sessions and connects to an address. Ctrl+Shift+O (Cmd+O on macOS) goes there.

- **The list** opens below it, 440 wide with rows 24 high. A session shows its name, its address and folders in quiet text, and how it connects. At most 8 are shown.
- **Order:** the session with exactly this name or address, names that start with the text, other names, and the rest. Then the address with SSH and with Telnet, and Quick Connect last. Text that is surely an address goes before sessions that only contain it.
- **Keys:** Up and Down choose, Enter takes the chosen row, which is the first one to start, and Escape goes back to the terminal.

## Tabs

Built in task 1.6. A mark before the name shows what the connection is doing. It is filled while the device can be used, so that color isn't the only difference.

| Mark | Meaning |
| --- | --- |
| Hollow yellow | Connecting |
| Yellow "?" | Needs an answer, such as a password |
| Green | Connected |
| Accent | New output since the tab was last on screen |
| Hollow red | Closed |

- Names of tabs in the background are quiet, except when there is new output or a question.
- The current tab always shows its close button. Others show it while the mouse is over them. Middle click closes too.
- Tabs are dragged to rearrange them, and scroll sideways when they don't fit.
- **Renaming** happens in the tab itself, and only changes that open tab.
- **Shortcuts:** Ctrl+Shift+K opens Quick Connect, Ctrl+Shift+W closes a tab, Ctrl+Tab and Ctrl+Shift+Tab switch tabs, and Alt+1 to Alt+9 go to a tab. On macOS, these use Cmd, except Ctrl+Tab. Plain Ctrl+K and Ctrl+W go to the device.

## Splits

Built in task 2.9. Each split is a tab group with its own tab bar.

- **Making one:** drag a tab to an edge of any terminal, press the split button at the right end of the tab bar, or choose "Split down" in the "..." menu beside it. The place where a dragged tab will land is tinted with the accent.
- **Splitting moves the tab.** When it is the only one in its group, splitting opens a second connection to the same device. The menu says "connects again". A serial port can't be opened twice, so there it is grayed out.
- **The blue line** is only on the tab you are typing in. Tabs that other groups show have the terminal's background without the line.
- **New tabs** open in the group in use, and a group goes away with its last tab.
- **Ctrl+F6** goes to the next group.
- **A login question** in a terminal you aren't typing in shows there without taking the keyboard.

## Command window

Built in task 3.3. A box under the terminals for sending a command to one or many sessions. Nothing of it shows until it is opened with Ctrl+Shift+J (Cmd+J on macOS) or from the View menu.

- **Above the box,** from left to right: a menu with who gets it, the sessions by name, and the Send button. The button always has the count, such as "Send to 4". Each target in the menu has its count too.
- **Left-out sessions** turn the line to "3 of 4 sessions" in normal text instead of quiet text. Pointing at it lists every name, and why some are left out.
- **After sending,** the line says to how many it went, until something else is typed. While several lines are on their way, Send turns into Stop.
- **Keys:** Enter sends, Shift+Enter starts a new line, Up and Down bring back earlier commands, and Escape goes back to the terminal.
- **Place:** it is a panel, so it can be moved and resized. The side below the terminals is 120 high to start.

## Menus and hiding things

- **Menus:** File, Edit, View and Session, in the title bar. On macOS they are at the top of the screen. More come when there is something to put in them.
- **On the right of each entry** is its shortcut, how many sessions or tabs it affects, or why it can't be used.
- **The buttons at the right end of the title bar** hide the panels on the left, below and on the right, and everything but the terminals. A side without panels has no button. The last button also hides the icon strip, the button bar and the status bar, and is forgotten when the window closes.
- **Full screen** is F11, or Ctrl+Cmd+F on macOS. Together with "Only the terminals", the title bar goes too, and F11 brings it back.

## Moving panels

Built in task 3.8.

- **Dragging a heading** moves a panel to the left, to the right or below the terminals. The right-click menu of the heading does the same.
- **Where it will land** is tinted blue with a blue line around it. Between other panels it is a 3 px blue line.
- **Left and right, panels are stacked.** Below, they are beside each other.
- **Edges and the lines between panels** can be dragged. They turn blue under the mouse.
- **While the layout is locked,** nothing can be dragged or resized, and the lines don't react to the mouse.
- **Layouts…** in the View menu opens a panel like the settings. It lists the saved layouts, and saves the window under a name.
- **A tab that came back without connecting** says "Not connected yet." with a Connect button.

## Status bar

- **Left:** "Connected 01:12:40", counting up, or what the connection is doing instead. When two or more tabs have dropped, a link beside it reconnects them all.
- **Right:** "SSH to 192.0.2.1", whether it is being logged, the terminal name, columns and rows, and the encoding.
- **While output is saved,** its progress is on the left, also when the status bar is hidden otherwise.
- **Layout lock:** a small padlock at the far left, open or closed. A click changes it for all windows.

## Connection messages

Built in task 1.12. They are in a strip along the bottom of the terminal.

- **A failure** has a red heading that says what went wrong, and one line below it that says what to do. Both together fit in a line or two.
- **Details stay in the log,** behind a "Show log" button beside Reconnect. That includes lists of algorithms and errors from the system.
- **A question** has a heading, one short line and its buttons.
- **Waiting to reconnect** shows "Trying again in 12 s" in quiet text, with Stop and Try now.
- **"Keep trying"** is beside Reconnect after a connection that may come back, and turns this on for that tab.

## Copy and paste

- Selected text has the accent at 30% over its background.
- **Preview:** a strip along the bottom, like the login questions, with the text in the terminal font, the two delays, a check box to wait for a prompt after each line, Paste and Cancel. A text file gets the same strip, with its name in the heading and Send instead of Paste.
- **Progress:** a small box in the top right corner, away from the newest lines. It shows only when sending takes longer than 0.3 seconds, and says so if the next line waits for a prompt. A text file that can't be sent says why in the same place, in a red outline.

## Find

A small box in the top right corner of the terminal, away from the newest lines. It has the text, "Match case", "Regular expression", older, newer and close.

- Every match in view is yellow at 20%. The current one is stronger and has a yellow outline, so that color isn't the only difference.
- A line below says when there is no match, when the regex is wrong, or when the search continued from the other end. Otherwise the box is one row.
- A match under the box or near the bottom edge is scrolled to the middle. Otherwise the view stays where it is.
- Opening it again in the same tab starts with the last text, selected, so that typing replaces it.

## Highlights and links

Built in task 3.1.

- **Green** is for what works, **yellow** for what may need a look and **red** for what is broken. A whole line on red is only for critical alarms.
- Only text that the device left without a color is highlighted, and words that are often harmless stay out of the starter lists.
- **Links** look like other text until the mouse is over them, and then have an underline. With Ctrl held (Cmd on a Mac), the underline turns to the accent and a note below it says where the link goes.

## Bell

- **Flash:** the text color at 20% over that terminal for 120 ms. It is the default, because a sound disturbs other people.
- At most one ring every half second, flash or sound.

## Button bar

![A button that opens a list, and the menu that switches button sets](images/button-bar.png)

Built in task 3.2.

- **Sets:** a menu at the left end switches between named sets of buttons, such as Cisco IOS and Linux servers.
- **The set follows the terminal.** Each session has a "Button set" setting, which it can inherit from its folder. Clicking into a terminal shows its set. "Follow the terminal" can be turned off to keep one set showing.
- **Without a saved session,** you get the set from the [template](#session-templates) you connected with, or the default set if it has none. Picking another changes that tab only, and is forgotten when the tab closes. We keep no list of choices by address: it would only grow, and addresses and sets change over time.
- **The app never guesses the set** from what is on the screen, because a wrong guess puts another device's commands in front of you.
- **Four kinds of button:** one that sends a command, one that asks for a value first (name ends in "…"), one that runs an [app action](#app-actions), and one that opens a list upward (small arrow). A list can hold the other three kinds.
- **Color marks:** the user picks the color. Our starter sets use green for looking, yellow for changing the device and blue for everything else.
- **Confirm first** is an option on each button, for commands such as a reload.
- **Hovering** shows exactly what a button will send or do.
- **Rows:** one to start, and up to three from the menu at the left end. Buttons are dragged to rearrange them, unless the layout is locked.
- **Right click** on a button edits it, takes it off this set or adds another one.
- **Values and "Confirm first"** come up in the strip along the bottom of the terminal, with exactly what will be sent. Enter sends and Escape cancels.
- **Keys:** a command can have one, such as F5. It works in terminals whose button set has the command, or in every terminal. The form refuses keys that type, and keys that the app or another command already has there.
- **Hiding it:** "Button bar" in the View menu. Keys go on working.

**The Commands section** of the sidebar has the whole library: each set with its buttons, then the commands that are on no button. Typing filters by name and by what is sent. Enter or a double click runs a command, F2 edits it and Delete takes it off its set. Dragging one onto another set or onto the bar adds a button there. Changing a command changes it on all its buttons.

Later: buttons that run scripts or workflows, and sharing a set as a file. Sending to many devices stays in the command window (task 3.3), which shows how many will receive it.

## App actions

![The "All tabs" button's list, a tab's right-click menu and a tab group's "..." menu](images/app-actions.png)

Menus, shortcuts and buttons share one list of actions, so each is built once. Where an action shows up depends on how much it affects:

| Place | Affects | Actions |
| --- | --- | --- |
| Right-click a tab | That tab | Reconnect, disconnect, clone, rename, save output, start or stop logging, close |
| "Disconnect others" and "Close others", in the same menu | Other tabs in its group | All but this tab, tabs to the left, tabs to the right |
| "..." menu of a tab group | Tabs in that group | Split down, reconnect all disconnected, disconnect all connected, close disconnected tabs, save output of these tabs, close tab group |
| File menu, and the ready-made "All tabs" button | Every open tab | Reconnect all disconnected, disconnect all connected, close all disconnected tabs, save output of all tabs |
| Other menus | The terminal in use | Copy, paste, select all, select all and copy, find, clear screen, clear scrollback, clear both, send text file, reset, send break, open the file browser, open a web page or program with this device's address |
| Shortcuts | | Next and previous tab, tabs 1 to 9, new window, page up and down, top and bottom of the history |

Quick Connect and full screen are in the menus too.

- **A user's own button can run any action** in the table except the shortcut row, including single-tab ones such as reconnect. The buttons we ship stick to "All tabs".
- **One "send break"** works on serial, Telnet and SSH.
- **Actions on several tabs show how many** they affect. Disconnecting several tabs asks first, and so does closing several tabs when any is live.
- **An action that can't work is grayed out,** such as reconnect on a live session.
- **A device's address is passed to a program as one plain value,** never as part of a command line that a shell reads.

**Left out:** printing, chat, transparency, a separate toggle for each bar, a list of VT keys, rare Telnet signals, sideways scrolling, clearing the SSH agent, and "save settings now".

### Saving output

This saves the history a tab already holds, for when logging wasn't on. It is part of task 2.10.

- **One tab:** "Save output to file" writes a text file.
- **Several tabs:** a tab group or all open tabs save as one text file for each tab, in a single zip.
- **File names** have the session name, address, date and time. Characters a system doesn't allow are replaced, and repeated names are numbered.
- **Passwords are masked** as they are in session logs.
- **It runs in the background,** with progress and Cancel at the right end of the tab bar, because full tabs can be large. Afterwards, "Show in folder" is there until it is dismissed.
- **Where:** a dialog asks, and starts in the log folder.

## Session templates

A template is a session without an address. It holds the same settings as any session, such as protocol, port, old algorithms, echo, logon steps, credential, jump host and button set.

The main reason for templates is that devices ask for a login at different times. A router usually asks while SSH connects. A TL1 device usually asks after SSH has connected, with `ACT-USER`, and some other devices also ask then. Some ask both times, so a template can hold one login for SSH and another for the logon steps.

- **In Quick Connect:** paste an address, pick a template above it and connect. The list shows only templates, never saved sessions, so it stays short with thousands of sessions.
- **Only the basics stay in the form:** protocol, address, port, user name, template and "Save session". Under the template, a line says if it brings a saved login, a jump host or logon steps. Serial has the port, speed, data bits, parity, stop bits and flow control instead of the address, port number and user name. Local shells stay listed below.
- **The template fills in the basics,** and you can change them for that one connection. The template itself doesn't change.
- **Everything else comes from the template,** such as the SSH key, old algorithms, jump host, local echo, what Enter sends and the idle text.
- **By keyboard:** the form opens in the address. Shift+Tab goes to the template, typing filters the list, such as `tl1`, and Enter goes back to the address.
- **Default** is the built-in template. Any other template can be made the default instead. An address typed in the title bar uses the default template too, when its protocol is the same.
- **Making one:** create a new template, or right-click a session and choose "Save as template". That copies the session without its address, leaves the original alone, and asks whether to keep the saved login.
- **Without making one:** right-click a session and choose "Connect to another address like this".
- **The user always picks the template.** The app never works it out from the address. It keeps no record of which template went with which address.
- **Saved logins:** Quick Connect shows which login will be used. The first time a saved login would go to a new address, the app asks before sending it. The question for the password says so, and has a "Use the saved one" button next to typing another. After that, this address isn't asked about again. With another user name than the saved login's, the saved login isn't used.
- **"Save session"** adds a name and a folder to the form, and the button becomes "Save and connect". It gives the new session its own copy of the settings. Changing the template later doesn't change it.
- **In the sidebar,** templates have their own section, folded to start, apart from real devices. A double click opens Quick Connect with that template. Right-click for edit, clone, "Use as default" and delete.

## Sizes

In GPUI pixels, before display scaling.

| Part | Size | Text |
| --- | --- | --- |
| Title bar | 30 high, search box 320 x 20 | 12 |
| Icon strip | 36 wide, 28 buttons, 16 icons | |
| Sidebar | 190 wide to start | |
| Section header | 24 high | 11.5 semibold |
| Session or file row | 20 high, 11 indent per level | 12, right-hand label 10.5 |
| Tab bar | 26 high | 12 |
| Button bar | 28 high, plus 24 for each extra row. Buttons are 20 high with a 3 x 10 color mark | 12 |
| Status bar | 20 high | 11 |
| Small icon button | 22, or 20 in section headers, with 14 icons | |
| Terminal | 8 padding at the sides, 6 at top and bottom | 13, line height 20 |

The interface font is Inter and the terminal font is JetBrains Mono. Both ship with the app. The terminal font, its size and its line height are settings. The mockup has room for 65 columns by 14 rows in each top terminal and 132 by 18 in the bottom one, in a 1280 x 800 window.

## Starting colors

One dark theme so far. The colors are our own, close to Arc Dark for the app and Tokyo Night for the terminal.

| App | | Terminal | |
| --- | --- | --- | --- |
| Bars and icon strip | `#2b2f3c` | Background | `#171822` |
| Sidebar | `#303543` | Text | `#b4bbdc` |
| Lines between panels | `#3a3f50` | Red | `#f7768e` |
| Text | `#dfe3ee` | Green | `#73daca` |
| Quiet text and icons | `#a3aabd` | Yellow | `#e0af68` |
| Accent | `#7aa2f7` | Blue | `#7aa2f7` |
| Selected row | accent at 20% | Magenta | `#bb8fe8` |
| | | Cyan | `#6cc7ec` |
| | | Cursor | `#c0caf5` |

`crates/vt/src/palette.rs` has all of them, with black, white and the bright ones.

- Named colors are bright enough to read as text, so on a background of one, text that would be hard to read turns black or white.
- The selected tab uses the terminal's background, so it reads as part of the terminal.
- Buttons in the button bar are `#3b4154`, `#474e64` on hover and `#4c5470` while their list is open. Lists are `#343a4b` with a `#4d5469` border.
- Other hover is white at 5 to 7%.
- **Licenses:** Tokyo Night, Catppuccin, Gruvbox and Nord are MIT, so ship their notices if we use them. The original Arc theme is GPL-3.0. Don't copy its files or color list.

## Building it

- Movable panels are GPUI Kit's dock (decision 14). Implement `DockAreaRenderer` and `TabGroupRenderer` from `gpui_kit::base::dock` to draw the tabs and dividers this way.
- GPUI Kit bundles only some of its icons. Others have to be listed in `icons.rs`, or nothing is drawn.
- The icon strip and the panels around the terminals are our own views, not dock panels. A new panel needs a line in the list and an arm in `section`, both in `workspace/panels.rs`.
- To turn ligatures off, set `FontFeatures::disable_ligatures()` on the terminal font.
- The settings open from the gear in the icon strip, or with Ctrl+Comma. The panel holds what people change often, and the settings file has the rest.

## Not decided yet

- The light theme, and which other themes to ship
- Whether sizes should be adjustable, for example a roomier option
