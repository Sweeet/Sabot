# Decisions

One entry per big choice, newest last. When a choice changes, add a new entry that names the one it replaces.

**1. License is Apache-2.0, with no GPL code (2026-12-30).** It matches GPUI and alacritty_terminal and is easy for companies to adopt. GPL code could force a license change, so we don't copy it or depend on it, including Zed's `terminal` and `terminal_view` crates. A license check fails the build if a GPL dependency appears.

**2. The terminal engine is alacritty_terminal, behind a thin layer (2026-12-30).** It is mature, pure Rust and Apache-2.0. The layer lets us swap it, because its memory use is a known problem (see 9). Task 0.3 compares it with libghostty-vt and confirms or replaces this choice.

**3. SSH is russh, with old algorithms off by default (2026-12-30).** It is pure Rust and already has most of the old algorithms that old devices need. They are weak, so a session must opt in. Whether they are enough is untested until task 0.2 runs on real devices.

**4. The session engine works with no window, and everything uses one command API (2026-12-30).** Later Python scripts and workflows must reach devices that have no open tab. Building this in from the start avoids a rewrite, and it keeps slow work away from the interface.

**5. Highlighting, logging and searching never block typing or drawing (2026-12-30).** Speed is the main reason this project exists, so these run on other threads.

**6. Secrets stay in the OS keychain and out of the repository (2026-12-30).** Settings files get copied and shared. Passwords, device addresses and raw session recordings are never committed.

**7. Fast-moving libraries are pinned to exact versions (2026-12-30).** GPUI is pre-1.0 and GPUI Kit requires one exact GPUI version. The starting set is gpui and gpui_platform 0.3.0, gpui-kit 1.2.0, russh 0.67.1 and alacritty_terminal 0.26.0. All are Apache-2.0. We upgrade when we choose to.

**8. Joe tests by hand on Windows only (2026-12-30).** Windows is the only system Joe has to test on. macOS and Linux get automated build and window checks. Speed targets are confirmed for Windows only until someone tests the others on real hardware.

**9. Keep 128,000 lines within 250 MB by compressing old lines (2026-12-30).** The two targets conflict with alacritty_terminal as it is: a full 200-column tab measured 609 MB on 2026-12-30, whatever the line length. Task 0.3 tests whether libghostty-vt's built-in compression, or our own store for older lines, meets the limit. Joe chose this over a higher memory limit or fewer lines, accepting more work in M0 and a possible engine change.

**10. MD5 and 96-bit MACs are added only if a device needs them (2026-12-30).** The PRD lists them, but russh doesn't have them and its MAC code can't be extended from outside. Supporting them means contributing to russh or keeping a patched copy, which is lasting work. Task 0.2 shows whether any device we test needs them.

**11. MPL-2.0 dependencies are allowed, unmodified (2026-12-30).** GPUI's Windows text library (`dwrote`) and the likely serial library (`serialport`) use MPL-2.0. It applies to those files only and doesn't affect our license. Where a dependency offers a choice that includes GPL, we take the other license.

**12. Use the SSH algorithms russh already has, and drop task 0.2 (2026-12-30).** This settles the open questions in 3 and 10. Joe expects the old algorithms that russh ships but leaves off by default to be enough, so there is no `ssh-probe` tool and v1 doesn't promise MD5 MACs, 96-bit MACs or Twofish. No old device has been tested yet. The first real check is task 1.3. If it fails, we reopen 10. Three things to handle in 1.3, from reading russh 0.67.1: it offers `ssh-rsa` (SHA-1) host keys by default, so we have to turn that off ourselves; it refuses group exchange under 2048 bits, so a device limited to that needs group 1 or group 14 instead; and it reports only the first kind of algorithm that fails to match, so our log has to read the device's full list itself.

**13. Keep alacritty_terminal as the terminal engine (2026-12-30).** This confirms 2. Joe chose it although libghostty-vt was 1.5 to 17 times as fast at parsing and used less memory ([engine-comparison.md](engine-comparison.md)). Joe's reasons: it is known to work with GPUI, including in Zed; it is pure Rust, so plain `cargo build` works everywhere with no Zig or Windows linker workarounds; the Rust bindings for libghostty-vt are still pre-1.0; and keyboard selection and regex search are built in.

What the comparison adds to those reasons:

- **Zed's code stays off limits.** Its `terminal_view` crate is GPL, so it can't be our reference (see 1). `gpui-terminal` (MIT or Apache-2.0) and `kivutar/zzy` (MIT) declare licenses we can use. Before using code from either, check that none of it was copied from Zed.
- **Threading didn't favor either engine.** Joe pointed to alacritty's shared lock. Our design gives the terminal to one thread so the interface never waits on a lock, so we won't use it.
- **libghostty-vt itself is stable since 1.0, and has a ready-made Windows DLL.** Only its Rust bindings are pre-1.0.
- **Built-in search covers only lines that alacritty_terminal holds.** If we compress older lines ourselves, find and selection there are our work.

**Still open: the 250 MB target in 9 isn't met.** A full 200-column tab uses about 621 MB. Task 0.7 decides between our own compressed store and a different limit. The engine stays behind the thin layer in `crates/vt`, so it can still be swapped.

**14. Panels use GPUI Kit's dock, and the file browser gets a Download button as well as dragging out (2026-12-30).** Task 0.4 tested both with simulated mouse input, and Joe confirmed them by hand on Windows. The test program is deleted.

| | Windows | macOS | Linux, Wayland | Linux, X11 |
| --- | --- | --- | --- | --- |
| Move, lock and restore panels | Yes | Not tried, same code | Not tried, same code | Yes |
| Drag files out | Yes, from the next GPUI release | Yes | Yes | No |

The app stays on GPUI 0.3.0 until GPUI and GPUI Kit both release a version with dragging out on Windows. The newest unreleased GPUI can't be combined with GPUI Kit 1.2.0. The Download button is needed anyway, for X11 and because GPUI only drags out files that are already on disk. A file dropped before its download finished never arrived, and Windows showed no error. The kit's lock doesn't stop resizing, so task 3.8 has to add that. GPUI Kit's components also need the permissive 0BSD license added to `deny.toml`.

**15. Keep history in alacritty_terminal's own storage, and raise the limit to 650 MB (2026-12-31).** This replaces the 250 MB target in 9 and settles the open question in 13. Joe chose it because several completely full tabs at once are unlikely, and it avoids a store of our own that find, selection and resizing would all have to understand. A full tab of 128,000 lines at 200 columns takes 621 MB. A tab uses memory only as its history fills, but short lines cost as much as long ones, and wider windows cost more in proportion.

Narrowing the window can go over the limit for a while. Lines that no longer fit are split in two before the oldest are dropped. On Linux, a full tab of mixed line lengths peaked at 746 MB when it went from 200 to 199 columns. The worst case, where every line exactly fills the window, reached 1,252 MB. Splitting lines in a full history also drops the oldest ones, and widening the window doesn't bring them back.

**16. Small speed checks now, and a manual speed test in M3 (2026-12-31).** Joe chose this over the full version of task 0.8. A few automated checks catch a change that clearly slows output, typing or drawing. The manual test is now task 3.11, because the PRD's smoothness target needs highlighting (3.1) and logging (1.11), and real SSH sessions say more than a local shell. The PRD's speed targets stay proposals until then. The risk is finding out late that the app misses them.

**17. The app looks like VS Code, condensed, with separate app and terminal themes (2026-12-31).** Joe chose this from mockups as good enough to start from. [DESIGN.md](DESIGN.md) has the layout, sizes and colors. The terminals get most of the window, and their background always differs from the rest. The session list doesn't show connection status, but tabs do. The cost is that we draw the tabs, dividers and sidebar ourselves instead of using GPUI Kit's default look.

**18. How SSH login works (2026-12-31).** Choices made while building task 1.1, beyond the M1 spec:

- **"Connect once"** trusts a new key without saving it, for lab devices that are reset often.
- **A key saved only in `~/.ssh/known_hosts` can't be forgotten in the app,** because we never change that file. The window shows the `ssh-keygen -R` command instead.
- **A damaged line counts only if it is about the device being connected to.** Damage elsewhere in the file doesn't stop other connections.
- **Keys typed before the login is finished are dropped.** Otherwise a password typed too early would go to the device's shell.
- **Windows needs no NASM,** because aws-lc-rs, russh's crypto library, brings prebuilt assembly for it.
- **GPUI Kit's shortcuts are turned off inside the terminal.** It claims Tab and Ctrl+C for the whole window.

**19. The button bar has sets that follow the terminal, and there is no TL1 profile (2026-12-31).** Joe chose both. [DESIGN.md](DESIGN.md#button-bar) describes the bar. A session's button set is a setting it can inherit from its folder, so the app never has to work out what kind of device it is talking to. The TL1 profile (PROT-11, task 3.4) only filled in the port, local echo, line endings and highlights. A folder of devices does the same, without a TL1 idea that competes with Telnet and SSH. The cost is that the first device takes a few settings by hand. Button colors move into v1, and task 3.2 gets bigger.

Buttons also run app actions such as reconnect all, from the same list as menus and shortcuts. Joe wanted a short, useful list, plus saving the output of one tab or of all tabs as a zip. [DESIGN.md](DESIGN.md#app-actions) says what is in and what is left out. This brings bulk actions (SESS-06) and full screen (UI-15) forward and adds LOG-10, so v1 goes from 97 to 100 features.

**20. Quick Connect uses session templates (2026-12-31).** Joe's idea. With only one set of default settings, a TL1 device and a router that need different ones can't both be a quick paste. So you pick a template beside the address. [DESIGN.md](DESIGN.md#session-templates) describes how it works.

- **A template is a session without an address,** not a separate kind of thing. Joe pointed out that a "profile" would be the same data.
- **The list shows only templates.** Picking from all saved sessions would be unusable with thousands of them.
- **The app never picks a template from the address.** Joe ruled this out as unreliable. It doesn't remember a template for each address either: over years that list would reach thousands of entries, and go wrong as addresses move and templates are deleted.
- **A saved login is confirmed the first time it goes to a new address,** because a wrong paste would otherwise send a password to the wrong device.
- **Password and keyboard-interactive logins don't need separate templates.** The device says which it accepts (task 1.1). Templates are for what a device can't tell us, such as a login it wants after SSH has connected. TL1 devices usually do, with `ACT-USER`, and so do some other devices. The app has to support a login during SSH, after it, or both.

This adds to 19 and doesn't bring the TL1 profile back: folders cover saved devices, and a template the user makes covers the rest. Templates are task 2.11, because they need saved sessions, credentials and logon steps. The M2 spec has to settle which setting wins when a session made from a template is saved into a folder that sets the same thing.

**21. The public repository starts without the earlier history (2026-12-31).** Decisions and tasks above this one were made in a private repository, so commits and pull requests from that time aren't here. The feature list keeps only the features we plan to build.

**22. The app is called Sabot (2026-12-31).** Joe chose it, with an icon of a dart breaking free of its casing. A sabot is the sleeve that carries a dart up a gun barrel and falls away once it is out. Icon files are in `assets/icon/`. The small sizes are drawn separately, so don't make them by shrinking the big one.

**23. How old SSH algorithms are allowed (2026-12-31).** Choices made while building task 1.3, beyond the M1 spec:

- **Old algorithms are asked about only when they would be enough.** If the device also needs something we don't have, the app names that instead of asking.
- **The yes counts for that tab only.** Until sessions can be saved (task 2.2), a new connection to the same device asks again, unless it is started with old algorithms allowed.
- **All old algorithms are allowed together,** after every good one in the list, so a device that has something better still uses it.
- **We listen in on the start of the connection.** russh doesn't pass on the device's lists, its group size or the length of a key it refuses. A small reader of our own gets a copy of those bytes. It only explains, and russh still makes every decision.
- **Tested against OpenSSH as well as russh's own server,** so a mistake that both ends of russh share would show. No old device has been tried yet.

**24. How tabs and Quick Connect work (2026-12-31).** Choices made while building task 1.6, beyond the M1 spec:

- **There is no list of recent connections.** The spec had one, but decision 20 came later and rules it out.
- **Quick Connect is Ctrl+Shift+K, not Ctrl+K as in the mockup.** Devices and shells use Ctrl+K to delete the rest of a line.
- **Started without a command, the app opens Quick Connect** instead of a local shell.
- **Reconnect stays in the same session,** so the old output is still above the new. What the last program switched on, such as mouse reports, is reset.
- **A background tab asks its question only once it is shown,** because the form would take the keyboard from the tab in use.
- **The tab strip is our own small one,** not GPUI Kit's dock yet. Splits (2.9) and the movable layout (3.8) bring in the dock, and each session is already a view that can move into it.
- **The sidebar, status bar and menus wait** for the tasks that give them something to hold.
- **Icons are Lucide,** from GPUI Kit's asset package. The installers (3.10) have to ship its ISC and MIT notices.

**25. How copy and paste work (2026-12-31).** Choices made while building task 1.7, beyond the M1 spec:

- **One line with a line break at its end gets a preview too,** because it would press Enter by itself.
- **Triple click copies a line without its line break,** so pasting it waits for Enter.
- **Hidden control characters are left out of every paste.** Text copied from a web page can contain Ctrl+C or escape sequences that nobody sees.
- **The transport reports when a line has really left.** A serial port accepts text long before it is on the wire, so counting from there would shrink the delay to nothing. It also means Cancel stops soon, even on a slow connection.
- **Typing isn't blocked during a paste,** so Ctrl+C still reaches the device. Anything typed lands between the pasted lines.
- **A second paste waits for the first,** and Cancel stops both.
- **On Linux, middle click pastes the last selection,** as other programs there do. Elsewhere it pastes the clipboard.

**26. How key login works (2026-12-31).** Choices made while building task 1.2, beyond the M1 spec:

- **A passphrase has its own question,** worded by the app. A device can ask for anything during a login, so its questions must not look like a request for the passphrase.
- **A key that doesn't work leads on to the password,** with the reason beside it, instead of ending the login. If the device takes only keys, the reason ends it.
- **`~/.ssh` isn't searched for keys.** A key is used if it is in an agent or chosen for the connection.
- **On Windows, both agents are asked,** the OpenSSH one first. Pageant gets a thread of its own, because older versions block the caller while they wait for their user.
- **For a device that doesn't say which RSA signatures it takes,** we try SHA-256, and then SHA-1 only if old algorithms are allowed.
- **Certificates in an agent are skipped.** Only plain keys are used.
- **Passphrases are not kept.** Reconnecting asks again until credentials can be saved (task 2.4). An agent avoids that.

**27. How settings work (2026-12-31).** Choices made while building task 1.10, beyond the M1 spec:

- **The app ships its fonts,** Inter and JetBrains Mono, which adds 2.3 MB. Windows has neither, and the look depends on them. Both are under the SIL Open Font License, so the installers (3.10) have to ship the notices in `assets/fonts/`.
- **A misspelled setting counts as a mistake,** so it is reported with its line instead of being ignored. The cost is that an older version of the app refuses a file with newer settings.
- **Zoom is for one tab and isn't saved.** The size for every tab is a setting.
- **Text on a named color turns black or white if it would be hard to read,** because the theme's bright red would otherwise hide white text. Exact colors, and text made invisible on purpose, stay as the device asked.
- **There is no theme setting yet,** because there is one theme.

**28. Short connection messages, with the log behind a button (2026-12-31).** Choices made while building task 1.12:

- **The connection log no longer opens by itself** after a failed login. It buried the message, and most failures don't need it.
- **"Show log" is there after every failed connection,** also one that broke after the login.
- **A message names at most four algorithms.** The log has the whole list.
- **A device's own words are cut off after two lines in the message.** The log has all of them.

**29. How terminal details work (2026-12-31).** Choices made while building task 1.9, beyond the M1 spec:

- **A thin layer in `crates/vt` corrects alacritty_terminal,** instead of a patched copy of it. vttest showed that it placed text on the wrong lines when positions count from the scroll region, and ignored a swapped screen and older ways to ask for the alternate screen.
- **The terminal says it is `xterm-256color`.** A name such as `vt220` also changes Home, End and Shift with the function keys to what that keyboard sent. A new name counts from the next connection.
- **The application keypad is left out,** because GPUI doesn't tell keypad keys from ordinary ones on Windows and macOS. The other gaps are in [terminal-gaps.md](terminal-gaps.md).
- **Backspace sends 127, and Ctrl+Backspace sends 8.** One setting swaps them. The Delete key stays the same.
- **On a Mac, Option types special characters** unless the setting makes it Meta.
- **The bell rings at most twice a second,** because a file that isn't text can ring hundreds of times and quick flashes are bad for some people.
- **New output doesn't pull you back to the bottom** while you read the history, unless the setting asks for it. Typing does.
- **A narrower window fills its empty rows first.** Lines that wrap would otherwise vanish into the history with room to spare below.
- **There is no answerback unless you write one,** because it is typed into the session when any output asks for it.

**30. How session logs work (2026-12-31).** Choices made while building task 1.11, beyond the M1 spec:

- **Off at first.** Right-clicking a tab starts and stops a log, and a setting starts one for every connection. A log started by hand goes on, in a new file, when that tab reconnects.
- **Logs go to "Sabot logs" in the home folder,** not to the documents folder, which Windows often copies to the cloud. The settings file can name another folder. On macOS and Linux, only the user can read the files.
- **A line is written once it is finished,** because corrections and passwords can only be handled in a whole line. A line that a program goes back up to change is written again.
- **What answers a password prompt is hidden by its place,** not by comparing it with the password. Otherwise a password that is also a common word, such as the user name, would be blanked out everywhere in the log. A line that pauses after a prompt such as `Password:` is hidden from there on. This covers passwords typed or sent in the terminal. The ones sent while SSH connects never reach it.
- **Four TL1 commands are covered:** `ACT-USER`, `ENT-USER-SECU`, `ED-USER-SECU` and `ED-PID`. Everything from their fourth colon on is hidden, so a forgotten colon or quote doesn't reveal the password. This also hides values beside it, such as a new user's rights, because vendors order them differently.
- **The log reads the output a second time,** on its own thread. That keeps the session's thread free, and speed checks cover output with a log running.

**31. How find and clear work (2026-12-31).** Choices made while building task 1.8, beyond the M1 spec:

- **We search with the `regex` crate instead of alacritty_terminal's own search.** Ours can stop after 2 ms and go on later, gives error messages that people can read, and has no patterns that make it take forever. It only needs the text of a line, so it would work with another terminal engine too.
- **Enter goes up, to older matches,** because the newest output is at the bottom and that is where people start.
- **The current match is the selection.** It can be copied, and alacritty_terminal already keeps a selection in place while lines scroll.
- **Upper and lower case are the same unless "Match case" is on.** Guessing from the text would surprise people.
- **Clearing the screen keeps the cursor's line and moves the rest into the history,** so nothing is lost by accident. Only "Clear scrollback" and "Clear both" delete anything.
- **Clear screen has a key and the other two don't,** because they can't be undone.
- **A small "..." menu in the tab bar** holds these until there are real menus. They are in the Edit menu since 43.

**32. How sessions are saved (2027-01-01).** Choices made in the [M2 spec](specs/M2.md):

- **All folders and sessions are in one text file,** `sessions.toml`, instead of one file each. Moving a folder is then one safe step, and the file is easy to copy. The cost is that one mistake, made by hand, holds up changes to all of them until it is fixed.
- **Sessions are linked by an ID, not by their path,** so a jump host still works after it is renamed or moved.
- **The file holds only what somebody chose.** What is left out comes from the folder and then from the default, so a change to a folder reaches everything that didn't choose otherwise.
- **A session made from a template keeps what the template sets, and that wins over its folder.** This settles the question in 20. The template was picked on purpose, and was made to get that device to log in. Values that the folder would give anyway are left out, so those go on following the folder.
- **The tree is always sorted by name.** An order by hand would need its own place in the file, and with many sessions people use the filter.
- **Saved passwords are tried once.** A wrong one that is sent again and again can lock an account.

**33. How the session tree works (2027-01-01).** Choices made while building task 2.2, beyond the M2 spec:

- **With saved sessions, the app opens with the keyboard in the filter,** instead of with Quick Connect. Typing part of a name and Enter is then all it takes.
- **Ctrl+Shift+E finds a session.** Ctrl+E without Shift goes to the device, which often uses it for the end of a line.
- **The filter also looks at folder names and notes,** so "lab rtr" finds the routers in the folder Lab.
- **A misspelled setting in `sessions.toml` is a mistake,** as in the settings file. The message names the session.
- **IDs come from the standard library's source of chance.** They only have to differ within one file, so they need no other crate.
- **An open tab keeps the name of a session that is deleted,** and can still reconnect.

**34. How text files are sent (2027-01-01).** Choices made while building task 3.7, which the [M3 spec](specs/M3.md) describes:

- **A file is typed, not pasted.** A shell that asks for bracketed paste would otherwise hold the whole file as one command until Enter is pressed. The cost is that an editor such as vim may indent the lines again.
- **The preview always shows,** because a file is picked by its name and the wrong one could change a device.
- **Text that isn't UTF-8 is read as Windows-1252,** because older editors on Windows write it. The preview shows if that guess is wrong.
- **At most 1 MB,** which is about 25,000 lines of configuration. The preview holds the whole file and stays quick at that size.

**35. How highlights and links work (2027-01-01).** Choices made while building task 3.1:

- **All patterns are one automaton,** from `regex-automata`, which the `regex` crate is made of. It reads each line once, however many patterns there are. The cost is that two highlights can't both color the same text: the one that starts first wins.
- **The session's thread does it, for the lines in view,** with at most about 2 ms for each screen. A slow regex colors some lines late instead of holding up output.
- **The starter lists are on at first.** Most people would never find them otherwise. The settings panel turns each one off.
- **The device's own colors are never changed,** so editors and other full-screen programs look as they should.
- **Own lists are written in the settings file,** not in a form. A form can come with the settings for folders (task 2.3).
- **A link opens with Ctrl+click,** because a plain click selects. This works in programs that use the mouse too.
- **Only `http` and `https` links open.** Output from a device must not be able to start another program.
- **"Search the web" uses Google** unless the settings file names another search engine.

**36. How credentials work (2027-01-01).** Choices made while building task 2.4, beyond the M2 spec:

- **We use `keyring-core` and the store for each system directly,** not the `keyring` crate around them. We can then keep secrets on this computer only, where Windows could otherwise copy them to others on the same network, and try again if the keychain wasn't ready.
- **A credential is either a password or a key's passphrase.** Otherwise a passphrase could be sent to a device that asks for a password.
- **The credential's user name wins over the session's,** because the password belongs to it.
- **Each secret is sent by itself once per connection, and not again after it was refused,** in any tab, until it is changed or the user presses "Use the saved one". Many tabs with one wrong password could lock an account.
- **Prompts for codes, tokens and new passwords are left to the user,** even though they hide what is typed.
- **A typed password is kept only if the device accepted it.** It goes before the saved one, because it is newer.
- **Deleting a credential leaves its sessions pointing at nothing,** and they ask. They must not silently take another one from their folder.
- **A password that was sent is hidden everywhere in the log.** This adds to 30, which hides the answer to a prompt only by its place. If a password is also a common word, that word is hidden too. We accept that for passwords the app sends, because a device may repeat them anywhere.

**37. How waiting for output works (2027-01-01).** Choices made while building task 2.1, beyond the M2 spec:

- **Everything waits through one object, `Expect`,** made before the command is sent. It remembers where the last match ended, so there are no separate marks to handle.
- **Text and regexes match within one line.** Searching across lines would mean searching all the output again for every new piece. The text before a match still has all the lines.
- **A regex waits for the end of its line or 200 ms of quiet.** Otherwise `Version (.*)` would match half a version whenever the output was cut there. Plain text, a known prompt and a TL1 reply match at once.
- **A prompt that was seen before is matched at once too,** so only the first one costs 200 ms.
- **A number with `%`, such as `50%`, isn't a prompt.** It is usually a download that pauses.
- **All searching is on one thread of its own,** so a slow pattern holds up neither output nor the window.
- **A paste that waits for prompts never gives up and never goes on by itself.** Sending the next line into a question could confirm something by accident. So text that gets no prompt between lines, such as a login banner, has to be pasted without this option.
- **It also leaves out the marks for pasted text,** because a shell would then show no prompt until the end.

**38. How log names and saved output work (2027-01-01).** Choices made while building task 2.10, beyond the M2 spec:

- **A log's time on a line is when the line was finished,** so a command has the time when Enter was pressed, not when the prompt appeared.
- **`{address}` has the port if it isn't the usual one,** and never the user. Otherwise all devices behind one console server would have the same name.
- **A name in braces that we don't know is a mistake in the settings,** not text in the file name.
- **Saved output is what the terminal holds at that moment.** All tabs are read together, and closing a tab meanwhile cuts nothing off. An open editor or menu is left out, and the history behind it is saved.
- **The history may grow a little past its limit while it is read,** by at most 32,768 lines, so that new output can't push out lines that are still to come.
- **Saved output hides more than a log does.** A log sees the device wait at a password prompt, but old lines only show text. So everything after a colon that follows a word such as "password" in its line is hidden, also in lines that only look like a prompt. Hiding too much is better than a file with a password in it.
- **The `zip` crate** (MIT) writes the zip, with only the usual way to compress.

**39. How port forwarding works (2027-01-01).** Choices made while building task 3.9, which the [M3 spec](specs/M3.md) describes:

- **Built before the rest of M3,** because it needs only SSH and the sidebar.
- **Forwards are added to a session that is open,** not in the session editor. That is where people notice that they need one, and the form can save it for next time.
- **Saving is off at first.** An open port is a way in, so one that opens with every connection should be a choice.
- **Any free port is the default.** Nobody has to think of one, and the double click uses it anyway.
- **Saved as short text,** such as `8443 to 192.0.2.1:443`, because a list of tables inside a session is hard to edit by hand.
- **A connection from the device is matched to a forward by its port only.** Devices write the address they listen on in different ways.

**40. How import and export work (2027-01-01).** Choices made while building task 2.7, beyond the M2 spec:

- **Importing a file again adds only what is new.** The new folder is named after the file, and a folder with that name is used again. A session that was changed here keeps its changes.
- **Serial sessions in `.mxtsessions` files are skipped.** The format isn't documented, and descriptions of it disagree about them.
- **Saved credentials are used by an import only if the user agrees.** The file says which address a password would go to, and it may come from somebody else. That includes credentials of folders. If sessions end up in a folder here that has one, the preview names it.
- **Old algorithms aren't turned on by an import.** The app asks at the first connection, as for any session.
- **Settings that we don't have are named only when somebody is likely to miss them,** such as jump hosts and logon steps. Exports can have hundreds for each session.
- **XML is read with `roxmltree` and old text encodings with `encoding_rs`.** GPUI brings in both already. It follows no links to other files, so an import can't read anything else.

**41. How the connect bar and auto reconnect work (2027-01-01).** Choices made while building task 2.6, beyond the M2 spec:

- **Ctrl+Shift+O goes to the box in the title bar,** and Ctrl+Shift+K still opens the Quick Connect form. On macOS, they are Cmd+O and Cmd+K.
- **An address goes before sessions that only contain it.** Otherwise Enter after `192.0.2.1` would open a session for `192.0.2.10`. A session with exactly that address still comes first.
- **An address is offered with SSH and with Telnet,** because nothing in it says which one the device speaks. Quick Connect takes over what was typed.
- **Whether a failure may pass is part of the reason that a connection closed.** A device that can't be reached is tried again, and a refused login never is, because that could lock an account.
- **A try that had to ask something is the last one.** Otherwise a device nobody is watching would get a new login every minute.
- **The waits start at 5 seconds again only after a connection has lasted a minute,** because some ports let you in and hang up at once.
- **An SSH device that hangs up without an exit code counts as lost,** as with Telnet. Many devices end a logout and a restart in the same way, and Stop is one click.
- **A try that starts by itself leaves the keyboard and the scroll position alone.** What you type elsewhere must not land in a password field.
- **A device that loses power doesn't say goodbye,** so the app notices only when the system gives up on a message that wasn't confirmed. That can take a few minutes.

**42. How the file browser works (2027-01-01).** Choices made while building tasks 3.5 and 3.6, described in the [M3 spec](specs/M3.md):

- **It starts folded, and asks the device nothing until it is opened.** An extra channel can upset an old device, and most sessions never need files.
- **SFTP uses `russh-sftp` for the messages only.** The copying is ours, because it has to slow down when it gets in the way of typing.
- **SCP commands are the older protocol, with `scp -t` and `scp -f`,** because that is what devices without SFTP have.
- **One transfer at a time for each connection.** Several at once would share the same line, and make typing slower.
- **Nothing is replaced without asking.** The one exception is a device that can't list its files, and there the window says so first.
- **Downloads go to one folder without asking,** and "Download to" asks. A question for every file would be in the way.
- **Deleting always asks,** because devices have no trash.
- **Files and Sessions share the height of the sidebar.** In 200 pixels, a folder would show seven files.
- **Dragging files out waits for the next GPUI release** (decision 14). "Show" opens the folder that a file was copied to.

**43. How splits and menus work (2027-01-01).** Choices made while building task 2.9:

- **Tab groups are in GPUI Kit's dock now** (decision 14), and we draw their tab bars ourselves. Our window keeps track of the tab in use, because the dock only knows which tab each group shows.
- **Splitting moves a tab and doesn't copy it.** With one tab in the group there is nothing to move, so it connects to the same device again.
- **One list of actions, `AppAction`, is behind menus, shortcuts and buttons.** It also says what each would affect, and why it can't be used. The button bar (3.2) uses the same list.
- **Alt+1 to Alt+9 go to a tab.** Devices use Ctrl+Shift+6, and Ctrl+Alt types characters on many keyboards. The cost is that Alt with a number no longer reaches a program on the device. F11 is full screen, and Shift+F1 still sends F11 in VT mode.
- **The menu bar is our own.** The kit's opens with Alt or F10 alone, and programs on devices use those.
- **Hiding everything but the terminals is one switch,** not one for each bar, as [DESIGN.md](DESIGN.md#app-actions) says.
- **"Open web page of this device" opens `https://` and its address.** Opening other programs comes with the button bar, where the user can name the program.
- **"Always on top" is left out,** because GPUI can't do it yet.

**44. How settings from folders work (2027-01-01).** Choices made while building task 2.3, beyond the M2 spec:

- **A folder's port only counts for sessions with the folder's protocol.** Otherwise a Telnet session would try the SSH port of its folder.
- **Each color comes from wherever it is set first,** so a folder can change only the background. The form has background, text and cursor. The 16 named colors can be set in `sessions.toml`.
- **A paste delay for a folder or session replaces both delays in the settings,** the one for serial connections too.
- **An empty text turns off what a folder has,** for the user name, credential and idle text. In the form, that works for the last two.
- **Saving from Quick Connect always keeps the protocol.** It was used to reach the device, so the folder chosen for it must not change it. Other values are kept only if they were chosen.
- **Only what was touched is written,** so a change that was made in the file meanwhile isn't lost.
- **Bulk edit changes the selected sessions, not selected folders,** and ignores what the filter or a closed folder hides. Nobody should change what they can't see.
- **Saved port forwards come from the folder as one list.** A session that adds or removes one gets a list of its own.
- **An exported folder takes along what it gets from the folders above it,** because those aren't in the file.
- **A session's own font that isn't installed is drawn as JetBrains Mono,** without a message, because the file may come from another computer.

**45. How logon steps and jump hosts work (2027-01-01).** Choices made while building task 2.5, beyond the M2 spec:

- **Steps are written with names in braces:** `{user}`, `{password}` and `{tag}` in what is sent, and `{prompt}` or `{reply}` to wait for. Other text in braces is sent as it is.
- **A wrong password is sent once.** The steps stop when a TL1 device answers `DENY`, and a saved password that didn't work isn't sent again by itself. The app asks instead. Otherwise an account could be locked.
- **Steps are one list,** like saved port forwards. A session that changes one gets a list of its own instead of the folder's.
- **The passphrase of a key never goes to a device.** A step that would use it asks instead.
- **A folder's jump host can be a session in the folder.** That session then connects directly, and so does any other that the folder's setting would lead back to itself. Only a loop that somebody set by hand is refused.
- **Tabs also share a jump host that failed.** Those that waited for it get the same answer, so it is asked only once.
- **Old algorithms that are allowed for a jump host** are saved with the jump host, not with the device behind it.
- **An exported folder takes its jump hosts along,** with the settings they get from their own folders. Without them nothing would connect elsewhere.
- **Credentials of steps need the same permission in an import** as any other. Where it isn't given, the step asks, and doesn't use the session's credential instead.
- **Deleting a session says how many others go through it.** They keep the setting, and connecting says that their jump host is gone.
- **`toml` uses its `preserve_order` feature,** so that steps are written in the order they are read, "wait for" first.

**46. How marked sessions work (2027-01-01).** Choices made while building task 2.8, beyond the M2 spec:

- **The setting is called `mark`,** because `colors` are already the terminal's own.
- **Eight fixed colors and no free choice.** Each one is checked to be readable in tabs and to stand out on the sidebar and the terminal.
- **The colors that warn have another shape than the others.** With one shape for all, a red production system and a green lab would look the same to many people.
- **The app gives the colors no meaning of its own.** Nothing is marked until somebody chooses a color, and nothing asks or behaves differently because of it.
- **The line is drawn over the terminal's empty edge.** If it took room, choosing a color would resize the device's screen.

**47. How session templates work (2027-01-01).** Choices made while building task 2.11, beyond decision 20 and the M2 spec:

- **Quick Connect lost every setting but the basics.** Whoever needs another one makes a template, edits the saved session, or picks "Connect to another address like this" on a session.
- **The built-in template can't be changed or deleted.** It is called Default until another template is the default, and Built-in after that.
- **What was typed stays when another template is picked,** except the protocol, because the template says how to connect.
- **A saved login needs a yes for each new address,** with its port. The yes is kept with the credential in `credentials.toml`, under `allowed`. Saved sessions don't ask, because somebody chose the login for them.
- **"Save session" doesn't count as that yes.** The login came from the template, so the app still asks the first time.
- **Another user name drops the template's saved login.** Its password belongs to somebody else.
- **A template can keep or drop the saved login** when it is made from a session. The app asks, because a template goes to any address.
- **Exports leave templates out,** and an import says how many it skipped. An export is for handing devices to somebody else.
- **Logon steps now also run without a saved session,** when the template has some.

**48. How saved commands, buttons and keys work (2027-01-01).** Choices made while building task 3.2, beyond the M3 spec:

- **A key belongs to a command, not to a list of keys.** There is one thing to edit, and the button's tooltip shows its key. By default it works only where the button set has the command, so F5 can differ between kinds of device.
- **The app's own shortcuts can't be taken.** A command that replaced "Copy" or "New tab" would be hard to find again.
- **A command with a value or a question shows all of what it will send** before it goes out. Values lose their control characters, so a pasted one can't press Enter.
- **Commands are typed like pasted text,** with the tab's delays, because slow consoles lose characters either way.
- **App actions never ask twice.** "Ask before sending" is only for text, because the actions that do harm already ask.
- **Tags for TL1 count up from 101 in each tab,** apart from the low numbers that people type.
- **The starter sets are in the app until something changes.** A new version can improve them for everybody who hasn't made their own.
- **Passwords don't belong in commands.** The file is plain text, and logon steps use the keychain.

**49. How the command window works (2027-01-01).** Choices made while building task 3.3, described in the [M3 spec](specs/M3.md):

- **The count is on the button and nothing asks again.** A question for each command would soon be clicked away without reading it.
- **Only sessions that were counted get the command.** One that connects between looking and pressing Enter doesn't.
- **It starts with "This session" in each window,** and the target isn't saved. Sending to all sessions is always a fresh choice.
- **"This session" follows the tab in use, but a tab group is chosen by itself.** It can be sent to while you look at another one. When it is gone, nobody gets the command.
- **Sessions with running logon steps are left out.** Typing would stop the steps, and the text could land in a password question.
- **An empty box sends nothing.** On a device, Enter alone can confirm a restart.
- **Text goes out as it was typed,** without codes such as `\r`, because commands have backslashes of their own.
- **Earlier commands stay in memory only.** People type passwords into such a box.

**50. How the movable layout works (2027-01-01).** Choices made while building task 3.8, beyond decision 14 and the M3 spec:

- **Only the tabs use GPUI Kit's dock.** Panels around the terminals are ours, because the dock would give each one a tab bar, and its lock doesn't stop resizing.
- **Three sides, without panels on top of each other or in windows of their own.** That covers the usual arrangements and stays easy to put right. "Reset panels" undoes everything.
- **Panels and the lock are the same in all windows.** Each window has its own tabs.
- **Tabs connect again at the start,** but not ones that somebody disconnected, or whose login was refused, so that an account isn't locked by a wrong password. A setting turns this off.
- **The output isn't kept,** because it can hold secrets.
- **The window is saved half a second after each change,** and not only at the end, so a crash loses nothing.
- **A mistake in the sessions file stops tabs from coming back,** and keeps what was saved. Otherwise one typing error would empty the window for good.
- **Opening a saved layout keeps connections** to devices that are in it, and asks before it closes others.
