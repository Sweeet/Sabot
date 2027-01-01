# Beta tests

Things only real gear, a real desktop or a long day of use can show. The automated tests cover the rest. Joe hands these out to beta testers once there is a release worth testing. Joe hasn't picked that release yet.

- **Ready after** is the task in [BUILD_PLAN.md](BUILD_PLAN.md) that builds the feature. A test can go out once that task is in the release.
- **Numbers never change,** so a report can say "test 104". New tests take the next free number in their section.
- They include the "Done when" checks of tasks marked `Built`, which nobody has tried by hand yet.

## Most useful testers

Joe tests on Windows. These fill the biggest gaps:

| Tester | Why |
| --- | --- |
| Uses a Mac, or Linux with Wayland or X11 | Nobody has used the app by hand on these |
| Has USB serial cables with different chips (FTDI, Prolific, CH340, Silicon Labs), or a switch with a USB console port | Each has its own driver, and break and unplugging depend on it |
| Has old routers, switches or other devices from any vendor | Old SSH and TL1 differ by vendor and software version |
| Reaches devices through a VPN, jump host or console server | Drops, delays and firewalls don't show up in a lab |
| Uses another terminal client every day | Notices what is missing or slower |

## Before testing

- **Use lab gear or a device you are allowed to interrupt.** Tests marked ⚠ can stop a device or change its configuration.
- **Never send passwords, addresses, hostnames or full session logs.** The connection log contains addresses, so replace them before sharing it. Device model and software version are fine, and useful.

**What to report:** test number, pass or fail, app version, operating system, device model and software version, and for serial the cable or chip. If it failed, add what you did, what you expected and what happened.

## 100: Serial

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 101 | Log in to a device over a real console cable, and run a command with several pages of output | Text is complete and readable, and typing doesn't lag | 1.5 |
| 102 | Repeat 101 at another speed the device supports, such as 115200 | No missing or garbled characters | 1.5 |
| 103 | ⚠ Send a break to a lab device that reacts to one. On many Cisco routers, a break early in startup opens ROMMON | The device reacts, with Ctrl+Shift+B and also with Ctrl+Break on Windows or Linux, or Cmd+B on a Mac | 1.5 |
| 104 | Unplug the USB end during a session, plug it back in and connect again | The app says the port was disconnected, and the second connection works without restarting the app | 1.5 |
| 105 | Open a port that another program is using | A clear message, and no freeze | 1.5 |
| 106 | Reboot a device while watching its console | The whole startup shows, and the session is still usable afterwards | 1.5 |
| 107 | Use a device or cable that needs hardware flow control | Long output arrives complete | 1.5 |
| 108 | ⚠ Paste a 500-line configuration into a lab device's console, then compare it with what the device saved | Nothing is lost or out of order. If lines are missing, raise the delay in the preview and try again. Report the delay that worked | 1.7 |
| 109 | With two or more USB cables plugged in, pick a port from the list | Each port has a name you can recognize | 1.6 |
| 110 | ⚠ Choose "Send text file…" in the Session menu and send a full configuration file to a lab device's console, then compare it with what the device saved | The preview names the file, nothing is lost or out of order, and the last line waits for Enter only if the file doesn't end with a line break | 3.7 |

## 200: Telnet and TL1

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 201 | Telnet to a router or switch and log in | Each typed character shows once, and the password doesn't show | 1.4 |
| 202 | Connect to a TL1 port that doesn't echo, with local echo on, and log in with `ACT-USER` | You see what you type, and the device answers `COMPLD` | 1.4 |
| 203 | Leave a TL1 session open while alarms or events arrive, and type a command meanwhile | Messages are complete, and your command still works | 1.4 |
| 204 | Connect through a console server's Telnet port | Login works, and Enter doesn't count twice | 1.4 |
| 205 | Connect to a device by its IPv6 address | It connects | 1.4 |
| 206 | ⚠ Send a break through a console server to a lab device | The device reacts | 1.4 |
| 207 | Set the port, local echo and highlights on a folder, then add a TL1 device to it that the app hasn't been tested with | The device needs only an address and a login, and `COMPLD`, `DENY` and alarms are colored | 3.1 |
| 208 | Use TL1 over SSH on a device that supports it | It works as it does over Telnet. The app doesn't ask for a password first if the device needs none for SSH | 1.4 |
| 209 | Make a template with the settings and login steps for a TL1 device. In Quick Connect, paste the address of a device you haven't saved and pick that template | You get logged in with no other settings to change, and the app asks before it sends a saved login to the new address | 2.11 |

## 300: SSH login

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 301 | Log in to a server and to a current router or switch, twice each | The key question appears only the first time | 1.1 |
| 302 | Log in with a one-time code or another extra prompt (RADIUS, TACACS+ or Duo) | Each prompt appears, and login works | 1.1 |
| 303 | Connect to a lab device whose key has changed, for example after a reset | The app stops before asking for a password, and shows both fingerprints | 1.1 |
| 304 | Log in to the oldest device you have | It offers to allow old algorithms, then logs in. If it can't, it names what the device needs. "Connect again" doesn't ask a second time | 1.3 |
| 305 | Fail a login on purpose, such as with a wrong password or port. Then press "Show log" and copy it | The short message is enough to know what went wrong and what to try. The log adds the details, and the copy has every line | 1.12 |
| 306 | Log in with a PuTTY key (PPK) and an OpenSSH key, each with a passphrase | Both work | 1.2 |
| 307 | Log in with a key from an agent: Pageant, the Windows OpenSSH agent, or the one on a Mac or Linux | It works without asking for the key's passphrase | 1.2 |
| 308 | Edit a session, set its jump host to a saved SSH session, and add "Enable login" under Logon. Connect. Then give the jump host one of its own | It logs in through one and through two, including the enable password. Questions name the jump host they are for | 2.5 |
| 309 | Connect to a jump host over SSH. Under "Port forwards" in the sidebar, press +, paste the address of a device's web page and add it. Double-click the new row, and type in the terminal while the page loads | The page loads in your browser, perhaps after a warning about its certificate, and typing stays quick | 3.9 |
| 314 | Save a forward with a session, disconnect and reconnect, then restart the app and open the session again | The forward is ready each time, without adding it again | 3.9 |
| 315 | Add a forward through a network device instead of a server | It works, or the row says that the device doesn't allow it | 3.9 |
| 310 | Connect over SSH to a device that lets SSH in without a password and asks for a login afterwards, and log in by hand | The app asks for no SSH password, and the device's own login works in the terminal | 1.1 |
| 311 | For a device that asks for a login after SSH has connected, set up steps in the session's Logon page, by "TL1 login" if it is a TL1 device. If you have one that also asks during SSH, try that too, with two credentials | You end up logged in without typing, and no password shows | 2.5 |
| 312 | With several keys in the agent, connect to a device that takes only a password | You get to the password. If the device hangs up first, the message says that it refused some keys, and "None" under Key in the session or template helps | 1.2 |
| 313 | Set Pageant to confirm each use of a key, connect, and wait a while before you agree | Other tabs stay quick meanwhile, and the login goes on after you agree | 1.2 |

## 400: Staying connected

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 401 | Keep ten sessions open for a full working day, with SSH, Telnet and serial mixed | None drops on its own, and the app stays quick | 1.6 |
| 402 | Leave a session idle for an hour behind a firewall or VPN that drops idle connections | It is still connected | 1.6 |
| 403 | Turn off the network or VPN, wait a few minutes and turn it back on | The tab shows the drop, and its history is kept | 1.6 |
| 404 | Put the computer to sleep with sessions open, then wake it | No freeze, and dropped sessions are shown as dropped | 1.6 |
| 405 | Reboot a device with auto reconnect on | The session comes back by itself | 2.6 |
| 406 | After a drop, choose Reconnect in the tab | You are connected again in the same tab, with the old output still above | 1.6 |
| 407 | On a device that logs out idle users, connect with "Send text when idle" on and a time shorter than its limit, then leave it alone | You stay logged in | 1.6 |

## 500: Terminal, copy and paste

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 501 | Use vim, htop and tmux on a server | They look right, and arrow and function keys work | 1.9 |
| 502 | Use the keys your devices rely on: Tab, `?`, Backspace, arrows, Ctrl+C, Ctrl+Z, Ctrl+Shift+6 | Each does what it does in your usual client | 1.9 |
| 503 | Print a very long configuration, and press Ctrl+C halfway | Scrolling is smooth, and output stops promptly | 1.1 |
| 504 | Resize the window while in a pager or editor on a device, then leave it | The screen redraws at the new size, and the lines from before are still there | 1.9 |
| 505 | Type with a non-US keyboard layout, including AltGr characters such as `@`, `\`, `{` and `\|` | Every character is right | 1.9 |
| 506 | Copy output into a text editor and an email, and paste several lines back into a lab device | Text and line breaks are right, and the preview shows first | 1.7 |
| 508 | Select text by dragging, double click, triple click and Alt-drag, also past the top edge into the history. Then select in vim or tmux with its mouse support on, holding Shift | You get exactly what was highlighted, and wrapped lines come out as one line | 1.7 |
| 509 | ⚠ Start a long paste into a lab device and press Cancel halfway | It stops within a second or two, and you can type normally | 1.7 |
| 510 | Ring the bell with `printf '\a'` on a server, or a wrong key on a device. Try Off, Flash and Sound in the settings | Nothing, a short flash of that tab, or the system's sound | 1.9 |
| 511 | If Backspace types `^H` or `^?` or does nothing on a device, change it in the settings | Backspace deletes a character, without reconnecting | 1.9 |
| 512 | Set `name = "vt220"` in the settings file, and connect to a device that has menus or function keys | Menus are drawn right, F1 to F10 work, and Shift+F1 to F10 work as F11 to F20 | 1.9 |
| 513 | On a Mac, set `option_is_meta = true`, and press Option+B and Option+F in a shell | The cursor moves a word back and forward | 1.9 |
| 507 | Search a session you have used all day, with plain text and with regex. Use Enter and Shift+Enter to go through the matches | Matches are right, and output carries on meanwhile | 1.8 |
| 514 | With a command half typed at a device's prompt, clear the screen, finish the command, then scroll up. Try "Clear both" too | The prompt moves to the top and typing goes on there. The old lines are in the history, or gone after "Clear both" | 1.8 |
| 515 | On Windows, clear the screen in Command Prompt, PowerShell and WSL, then run a few commands | Report where the new output appears. It may land lower than the prompt | 1.8 |
| 516 | Use your devices for a while with the highlights on, and run commands that show states, errors and alarms | The colors help. Report words that are colored and shouldn't be, and ones that are missing, with the device's model | 3.1 |
| 517 | Hold Ctrl (Cmd on a Mac) over a web address in the output, then click it. Try a long one that wraps too | The note shows the whole address, and your browser opens it | 3.1 |
| 518 | Select an error message and choose "Search the web" in the Edit menu | Your browser searches for it | 3.1 |
| 519 | Choose "Open settings file" and add your own list of highlights, as the example there shows. Make a mistake in it on purpose too | The colors show when you come back to the app, and a mistake is explained | 3.1 |
| 520 | ⚠ Paste 20 or more lines of configuration into a lab device with "Wait for a prompt after each line" on, and no delays. Include a line that the device asks a question about | Each line goes out after the device's prompt, also where the prompt changes between modes. It stops at the question until you answer it. Report prompts that aren't recognized | 2.1 |

## 600: Each operating system

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 601 | Install and open the release on a computer that has never had it. Try a locked-down work PC if you have one | It opens. Report every warning from the system or antivirus | 3.10 |
| 602 | On Windows, set the display scale to 100%, 125%, 150% and 200%, and restart the app each time. Then move the window between two screens with different scaling | Text is as sharp as in other apps, and the right size | 1.6 |
| 603 | Use the app for an hour on a Mac | Report anything that feels wrong, such as shortcuts, menus or scrolling | 1.10 |
| 604 | Use the app for an hour on Linux. Say which desktop, and Wayland or X11 | Windows, copy and paste, and scaling work | 1.10 |
| 605 | Open each local shell you have: Command Prompt, PowerShell, WSL, zsh and so on | Each opens and works in a tab | 1.6 |
| 606 | Use the app over Remote Desktop or in a virtual machine | It opens and is usable. Report if it feels slow | 1.6 |
| 607 | Open the settings with the gear, change the font, size and cursor, then choose "Open settings file" and change a color there | Each change shows at once, or when you come back from the editor, and all of them are still there after a restart | 1.10 |

## 700: Daily work

| No. | Do this | It passes if | Ready after |
| --- | --- | --- | --- |
| 701 | Import your own session export from another client, with "…" beside Sessions. Keep the file to yourself | The preview counts are right, and so are folders, names, addresses, ports and users. Report what didn't come across | 2.7 |
| 724 | Import a device list from a spreadsheet, saved as CSV. Then import the same file again | The columns are matched, or you can choose them. The second time there is nothing to add | 2.7 |
| 725 | Export a folder, look at the file in a text editor, then import it on another computer | Everything is there and no password is | 2.7 |
| 702 | Find and open a device in your full session list, with Ctrl+Shift+E, part of its name or notes, and Enter | Filtering is instant | 2.2 |
| 713 | Save a few devices, from + and with "Save session" in Quick Connect. Put them in folders, drag them around, clone one, delete a folder and restart the app | Everything is as you left it, also which folders are open | 2.2 |
| 714 | While the app runs, change a name in `sessions.toml` in the settings folder and come back. Then make a mistake in the file | The new name shows. The mistake is reported with its line or entry, and the sessions stay as they were | 2.2 |
| 715 | Save an old device as a session without allowing old algorithms, and connect twice | You are asked only the first time | 2.2 |
| 726 | In the box in the title bar, type part of a session's name and press Enter. Do the same with the address of a device that isn't saved | Each opens in a new tab, and the first row was always what you meant | 2.6 |
| 727 | ⚠ Edit a lab device, set "If lost" to "Connect again", connect, and restart the device | The tab counts down, keeps trying and comes back, or stops at the password. Report how long it took to notice, also if you cut the power instead | 2.6 |
| 728 | Connect to a device without that setting, unplug the network, and choose "Keep trying" once the tab says it closed. Plug it in again after a few minutes | The tab connects again by itself, and Stop ends it | 2.6 |
| 729 | With the setting on, unplug a USB console cable and plug it in again | The console comes back in the same tab | 2.6 |
| 740 | Put a few devices in a folder. Right-click the folder, choose Edit, and set a user name and a background color. Then give one device its own user name | All of them use the folder's values, open tabs change color at once, and the one device keeps its own. Its editor says where each value comes from | 2.3 |
| 741 | Select several sessions with Ctrl and Shift, right-click and choose Edit. Change one thing and look at the sessions again | The number in the form is right, and nothing else has changed | 2.3 |
| 742 | Edit the folder with your production devices, and under Terminal, choose red next to "Mark". Give your lab folder another color, and work with both open for a day, also side by side | You always know which device is in production without reading its name, the text in the tabs is readable, and the color doesn't get in the way | 2.8 |
| 744 | Open two tabs through the same jump host, then close one. Then disconnect or restart the jump host | The second tab opens faster and stays open when the first closes. Losing the jump host closes it with a message that names the jump host | 2.5 |
| 745 | Put a wrong password in the credential of a logon step. Use a lab device that doesn't lock accounts | The password is sent once. The steps stop, a line says at which step, and you can go on by hand | 2.5 |
| 746 | Connect to a device with logon steps, and type something before they are done | The steps stop at once, and nothing is mixed into what you typed | 2.5 |
| 747 | Connect to devices you haven't saved with Quick Connect for a few days, using a template for each kind | You never miss a setting that the form no longer has. Report any that you changed for a single connection | 2.11 |
| 748 | Use a template with a saved login for a new address, press "Use the saved one", then connect to it again, also after a restart. Then type another user name | It asks only the first time. With another user name, the saved login isn't used | 2.11 |
| 749 | Right-click a session that works and choose "Save as template". Use the template for a similar device, with "Save session" on | The app asks whether to keep the saved login. The new session connects by itself from then on, and the old one is unchanged | 2.11 |
| 703 | Save a password, restart both the app and the computer, and connect | Login works, and the password isn't in any settings file | 2.4 |
| 716 | Save a credential, use it in two sessions, then change its password once. Delete it at the end | Both sessions log in with the new password. Deleting says that two sessions use it, and they ask for a password afterwards | 2.4 |
| 717 | Save a wrong password and connect. Use a lab device that doesn't lock accounts | It is tried once. You are asked, and the message names the credential | 2.4 |
| 718 | Save the passphrase of a key file and connect with that key | You aren't asked for it | 2.4 |
| 719 | Type a password, tick "Keep this password until Sabot closes", reconnect, and open another tab to the same device. Then restart the app | You are asked only once before the restart, and again after it | 2.4 |
| 720 | On Linux, lock the keyring and connect with a saved password. Then try a desktop that has no keyring | The system asks to unlock it and other tabs keep working. Without a keyring, the app says so and asks for the password | 2.4 |
| 721 | On macOS, connect with a saved password, also after updating the app | Login works. Report it if macOS asks for permission each time | 2.4 |
| 704 | Right-click a tab and choose "Start logging". Log in to a device, by TL1 if you have one, and also mistype the password and correct it. Then read the file | Nothing is missing, and no password shows | 1.11 |
| 712 | In the settings, turn on the session log for every connection, and use the app for a day. Edit long commands, page through output and open vim or a menu | The logs read well, with one for each connection. Full-screen programs are left out | 1.11 |
| 760 | Edit your folders and choose a button set for each, under Terminal. Work with the button bar for a few days | The bar always shows the right set for the terminal you are in. Report commands that you missed in the ready-made sets | 3.2 |
| 761 | Make a command that you often type. Give it a button and a key, such as F5 or one with Ctrl and Alt on your keyboard layout. Then use the key in a different kind of terminal | The button and the key do the same. In a terminal with another set, the key does what that set or the device says | 3.2 |
| 762 | ⚠ On a lab device, use a button that asks for a value and one that asks before sending | You see exactly what will be sent, Escape sends nothing, and you can go on typing in the terminal afterwards | 3.2 |
| 763 | Make a set of your own. Drag buttons within the bar, and commands from the sidebar onto the bar and into a list. Restart the app | Everything is as you left it | 3.2 |
| 764 | On a TL1 device, use the buttons of the TL1 set a few times | Each command has a new number as its tag, and the device accepts it | 3.2 |
| 705 | ⚠ Open several lab devices, press Ctrl+Shift+J (Cmd+J on a Mac), choose "All sessions" and send one harmless command, such as `show clock` | The count is right before sending, and each device gets it once | 3.3 |
| 750 | ⚠ With lab devices in two tab groups, send a harmless command to each target in the menu. Disconnect one device and try again | Only the sessions that were counted get it. The disconnected one is left out, and pointing at the count says why | 3.3 |
| 751 | ⚠ Send several lines to a few lab devices at once, also over a console cable, then send a longer text and press Stop | Every device gets all lines in order, and Stop ends it on all of them | 3.3 |
| 706 | Open Files in the sidebar. Copy files both ways with a server and with a network device, including a large one such as a software image, and cancel one | Files match (compare checksums), and typing stays quick | 3.5 |
| 707 | Copy a file to a device that has no SFTP | It copies with SCP | 3.6 |
| 730 | Drag files and a folder from your desktop onto the file list, onto a folder in it, and right after typing in the terminal | They are uploaded to where you dropped them | 3.5 |
| 731 | Choose "Files only" in a session or template, connect to a server, and download and upload something | The tab shows the files, and no terminal | 3.5 |
| 732 | Open the Files section with an old device, and then go on working in its terminal | The section shows its files, or says that there are none. The terminal isn't disturbed | 3.5 |
| 708 | Drag the headings of some panels to the left, to the right and below the terminals, and split the tabs. Close the app and start it again | The window, panels, splits and tabs come back, and the tabs connect | 3.8 |
| 755 | With several tabs connected, restart the computer without closing the app first. Then start the app | The same tabs come back. One that you had disconnected yourself stays disconnected | 3.8 |
| 756 | Put windows on two screens, also with different scaling, and restart the app. Then unplug one screen and restart it again | Each window comes back where it was. Without its screen, it still comes back where you can reach it | 3.8 |
| 757 | Lock the layout with the padlock at the bottom left, and work for a day. Try to drag tabs, panels and the lines between them | Nothing moves, and selecting text in the terminal still works | 3.8 |
| 758 | Save two layouts under View > Layouts, and switch between them while devices are connected | Devices that are in both stay connected. You are asked before others are closed | 3.8 |
| 722 | In the settings, change the log name, for example to `{address}/{date} {time}`, and turn on the time on each line. Log a session | The file is where the name says, and each line starts with the right time | 2.10 |
| 723 | Save the output of one tab on each system you have, also with vim or a menu open in it | The system's own dialog opens, and the file has everything from before the program was opened | 2.10 |
| 709 | Do a normal day's work with highlighting and logging on | Report anything that feels slow, and where. Task 3.11 does the measuring | 3.11 |
| 710 | Use only this app for a week | Report each time you went back to another client, and why | 3.10 |
| 711 | Open several busy tabs, including one with a login in it, and save the output of all tabs | You get one zip with a text file for each tab, nothing is missing, no password shows, and typing stays quick meanwhile | 2.10 |
| 733 | Put three devices beside and below each other by dragging their tabs, and work in them for an hour. Drag the lines between them | You always see which one you are typing in, and each device uses its new size | 2.9 |
| 734 | Disconnect from the network or VPN with several tabs open, connect again, and press the reconnect link at the bottom left | Every dropped tab comes back, and the count was right | 2.9 |
| 735 | Go through every menu, by mouse and by arrow keys. Right-click tabs, and use "..." on a tab group | The counts are right, several tabs are only disconnected or closed after a question, and you can type in the terminal again afterwards | 2.9 |
| 736 | Press F11, then the button at the right end of the title bar, and then F11 again. Open a second window too | Only the terminals are left, and F11 brings the title bar back | 2.9 |
| 737 | Press Alt+1 to Alt+9 and Ctrl+F6 with your keyboard layout, and use Alt in programs on a device that need it | Tabs and groups switch. Report any program that needed Alt and a number | 2.9 |

## Before the first tester starts

- [ ] Joe picks the release, and which tests go with it
- [ ] Testers have a release to download
- [ ] There is a place for reports that testers can reach and that keeps device details private

## Results

One line per report. Leave out names, addresses and hostnames.

| Test | Version | System | Device and software | Result |
| --- | --- | --- | --- | --- |
