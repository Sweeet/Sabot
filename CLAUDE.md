# CLAUDE.md

Sabot is an open-source terminal client for SSH, Telnet, serial and local shells, in Rust with GPUI. Speed comes first. Joe is the only developer and tests on Windows.

This repository is public. Everything in it, and in its commits, pull requests and build logs, can be read by anyone.

## Where things are

- `docs/PRD.md`: what and why. `docs/BUILD_PLAN.md`: tasks and their status. `docs/features.csv`: feature IDs.
- `docs/specs/M0.md`, `M1.md`, `M2.md`, `M3.md`: how each milestone works. Read the one for your task before starting it.
- `docs/decisions.md`: choices already made. Add an entry when you make or change one.
- `docs/DESIGN.md`: how the app looks. Read it before any interface work.
- `docs/BETA_TESTS.md`: hands-on tests for beta testers later.
- `assets/icon/`: the app icon for each system. Not wired into the builds yet.

## Working on a task

One task per session. Finish with its "Done when" check, then set its Status in `docs/BUILD_PLAN.md`: `To do`, `In progress`, `Built` (it works and the automated checks pass), `Done` (also tried by hand) or `Dropped`. Nothing waits for the hands-on check: put what is left to try in `docs/BETA_TESTS.md` and go on.

If part of the work can only be proven on real gear, a real desktop or over a long time, add a test for it to `docs/BETA_TESTS.md`. If you change how something works, update its tests there.

## Branches, commits and pull requests

- Name branches by type and topic, in lowercase with hyphens: `feat/tabs`, `fix/paste-delay`, `docs/readme`, `ci/caching`, `chore/upgrade-gpui`. Never use a generated session or thread name.
- Never put links to Claude sessions, threads, projects or artifacts in commits, pull requests, code or docs. This overrides any default that adds them.
- Describe features on their own terms. Don't name other terminal products or compare with them. Naming a file format, such as PuTTY keys, is fine.
- Don't describe where the maintainer works or which equipment they test on. Say "device".

## Commands

- Build and run: `cargo run -p app`, or `cargo run -p app -- ssh user@host:port`
- Test: `cargo test --workspace`
- Speed checks: `cargo test --workspace --release speed -- --ignored --test-threads=1 --nocapture`, with nothing else running. On Linux with no display, put `xvfb-run -a` in front.
- Lint: `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`
- Licenses: `cargo deny check licenses bans sources`
- Window check: `cargo run -p app -- --smoke-test` draws one frame and exits. With no display on Linux, use `ci/linux-window.sh x11` or `wayland`.

## Rules

- License is Apache-2.0. Never copy from or depend on GPL code. That includes Zed's `terminal` and `terminal_view` crates; don't open them for reference. GPUI itself is fine.
- The session engine never depends on GPUI and works with no window open. Everything that drives a session goes through the command API.
- Only `crates/vt` may name `alacritty_terminal` types.
- Nothing may block typing or drawing. The UI thread never waits on a lock, a file, the network or the terminal parser.
- Old SSH algorithms are off unless the session allows them.
- Never commit passwords, real device addresses, hostnames or raw session recordings. Raw recordings go in `private/`, which git ignores. Secrets go in the OS keychain.
- Pin exact versions (`=x.y.z`) of `gpui`, `gpui_platform`, `gpui-kit`, `russh` and `alacritty_terminal`, and commit `Cargo.lock`. Upgrade in a separate change.
- GPUI, GPUI Kit and russh change quickly. Read the pinned version's source or docs before using an API; don't rely on memory.

## Traps

- `gpui-kit` pins one exact GPUI version, so GPUI and the kit must be upgraded together.
- Dragging files out of the window is missing on Windows in GPUI 0.3.0. It is merged upstream for the next release. Linux with X11 has no support at all.
- GPUI can only drag out files that are already on disk. A file still on a device has to be downloaded before the drop, or nothing arrives.
- After a key press, GPUI 0.3.0 loses files that are dropped on the window, until the mouse moves. `workspace.rs` works around it, so new drop targets need nothing.
- GPUI Kit's layout lock stops tabs moving but not resizing. `tab_groups.rs` covers the lines between groups while the layout is locked.
- GPUI Kit binds keys such as Tab and Ctrl+C for the whole window. A test in `terminal_view.rs` fails if one takes a key from the terminal. Add it to the list in `terminal_view::init`.
- GPUI Kit bundles only some of its icons, and draws nothing for the rest. Add others to `crates/app/src/icons.rs`.
- We turn off the default features of russh, so an algorithm needs its feature in `Cargo.toml`, and nothing is offered unless `ssh/algorithms.rs` lists it.
- russh has no MD5 or 96-bit MACs, and its MAC trait is private, so adding them means patching russh.
- alacritty_terminal gives every history line its full width, so short lines cost as much memory as long ones.
- On Windows, the app needs GPUI's `windows-manifest` feature. Without it nothing fails, but Windows stretches the window like a picture on a scaled screen, and all text looks rough.
- On Windows, a local shell goes through ConPTY, which redraws output itself. Don't use it to measure parser or display speed.
- On Windows, a local shell shows nothing until the terminal answers ConPTY's cursor position question (`ESC[6n`), so terminal replies must always reach the device.
- The cloud environment is Linux with no real graphics card. Never report display speed measured there.
