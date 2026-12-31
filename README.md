# Sabot

<img src="docs/images/banner.png" width="1280" alt="Sabot: SSH, Telnet and serial terminal for network engineers">

Sabot is an open-source terminal client for SSH, Telnet, serial and local shells, written in Rust with [GPUI](https://github.com/zed-industries/gpui).

**Status: early development.** There is no release yet. You can open SSH, Telnet, serial and local shell connections in tabs. Saved sessions, copy and paste, and logging are not built yet. The [build plan](docs/BUILD_PLAN.md) shows what is done and what is next.

![Mockup of the planned window, with sessions and files on the left and three terminals](docs/images/look.png)

The picture is a mockup of the plan, with made-up devices.

## What it aims for

- **Fast.** Highlighting, logging and searching never hold up typing or drawing.
- **One place for many devices.** Saved sessions in folders, shared credentials, jump hosts, saved commands, and files beside the terminal.
- **Works with old devices.** Old SSH algorithms are available, but off until you allow them for a connection.
- **Windows, macOS and Linux.** Windows gets the most hands-on testing so far.

## Try it

You need [Rust](https://rustup.rs). The right version installs itself.

```sh
cargo run -p app                              # opens Quick Connect
cargo run -p app -- shell                     # local shell
cargo run -p app -- ssh user@host:22
cargo run -p app -- telnet host:23
cargo run -p app -- serial COM3 9600
```

On Linux, install the system libraries listed in [the build file](.github/workflows/ci.yml) first.

## More

- [What we are building and why](docs/PRD.md)
- [Design guide](docs/DESIGN.md)
- [Decisions so far](docs/decisions.md)

## License

[Apache-2.0](LICENSE). Contributions are accepted under the same license.
