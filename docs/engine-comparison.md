# Terminal engine comparison (task 0.3)

Measured 2026-12-30 on the Linux cloud machine: alacritty_terminal 0.26.0 against libghostty-vt 1.1.0. A GitHub Windows machine gave the same ranking. Speeds are relative only, and don't include drawing. The tool was deleted after the choice.

**Choice:** Joe kept alacritty_terminal (decision 13). The memory limit was 250 MB at the time. Task 0.7 raised it to 650 MB (decision 15).

**Result:** libghostty-vt was the only candidate that met the rule in the M0 spec. It parses 1.5 to 7 times as fast as alacritty_terminal on Linux, 1.5 to 17 times on Windows, and uses less than 250 MB of physical memory on both.

## Full 128,000-line tab, 200 columns

| Output | Engine | Speed, MB/s | Memory while busy, MB | Memory when idle, MB |
| --- | --- | --- | --- | --- |
| Plain text, full width | alacritty_terminal | 95 | 621 | 621 |
| | alacritty_terminal + our store | 59 | 32 | 32 |
| | libghostty-vt | 594 | 224 | 63 |
| New color on every word | alacritty_terminal | 110 | 621 | 621 |
| | alacritty_terminal + our store | 61 | 50 | 50 |
| | libghostty-vt | 171 | 241 | 116 |
| Short lines | alacritty_terminal | 68 | 621 | 621 |
| | alacritty_terminal + our store | 39 | 20 | 20 |
| | libghostty-vt | 162 | 224 | 18 |
| Random characters | alacritty_terminal | 92 | 621 | 621 |
| | alacritty_terminal + our store | 64 | 41 | 41 |
| | libghostty-vt | 556 | 224 | 80 |
| Full-screen redraws, no history | alacritty_terminal | 134 | 1 | 1 |
| | alacritty_terminal + our store | 134 | 1 | 1 |
| | libghostty-vt | 205 | 2 | 2 |

**On Windows,** 200 columns, one run each:

| Output | alacritty_terminal | alacritty_terminal + our store | libghostty-vt | libghostty-vt memory, busy / idle |
| --- | --- | --- | --- | --- |
| Plain text | 99 MB/s | 59 MB/s | 1,692 MB/s | 222 / 61 MB |
| New color on every word | 156 MB/s | 90 MB/s | 236 MB/s | 239 / 113 MB |
| Short lines | 83 MB/s | 45 MB/s | 445 MB/s | 223 / 16 MB |
| Full-screen redraws | 177 MB/s | 180 MB/s | 264 MB/s | 1 / 0 MB |

alacritty_terminal used 636 MB on Windows.

On Linux at 80 columns, libghostty-vt is still faster in every test (176 to 506 MB/s against 69 to 135). There, plain alacritty_terminal needs 252 MB and libghostty-vt at most 107 MB.

Every engine got the same bytes in 16 KB slices, in a fresh process, with history already full. Figures are the best of three runs, and all engines ended with the same text in the last 127,000 lines.

## What the numbers mean

- **libghostty-vt compresses only when asked.** "Busy" is before any compression and "idle" is after. Compressing a full tab took 0.1 to 0.7 seconds, in steps of about 1.7 ms or less, so typing can go ahead between steps.
- **Compressing during heavy output is slow.** It cut libghostty-vt to 46 to 71 MB/s at 200 columns. So compress when a tab goes quiet, and during output only if the tab nears its limit. Windows wider than about 200 columns would need that.
- **Our own store is an unoptimized prototype.** Moving its work to another thread would help, but it can't beat plain alacritty_terminal, which does the parsing.
- **Resizing a full tab is slow in both.** It took 0.3 seconds for plain text in both, and 0.6 seconds for heavy color in libghostty-vt against 0.3. This runs on the session's own thread, so it doesn't block the window, but 0.7 should watch it.

## Cost of owning each

| | alacritty_terminal + our store | libghostty-vt |
| --- | --- | --- |
| Language and license | Rust, Apache-2.0 | Zig with a C interface, MIT |
| Stability | Pre-1.0 | 1.0 came out in November 2026, with a promise that 1.x releases stay compatible |
| Building on Windows | Nothing extra | Official ready-made DLL, shipped beside our program. Microsoft's linker can't use the static version |
| Building on Linux | Nothing extra | Needs Zig 0.17 |
| Building on macOS | Nothing extra | Official ready-made library |
| Our own code | The store, plus find, selection and resize across two places | A thin wrapper with `unsafe` calls |
| Find | Regex built in for recent lines only | Built-in find is plain text only. Regex means reading the text out (0.15 to 0.45 seconds for a full 200-column tab) and searching it ourselves |
| License check | `cargo deny` covers it | `cargo deny` can't see inside it, so we list its parts by hand |

The spec said libghostty-vt has no stable API and always needs the Zig compiler. Both are out of date.

**Behavior check.** Both engines replayed the 45 recordings in alacritty's own test suite. The visible text matched in 36, including every vim, tmux, htop, fish and zsh recording. The other nine use rare features, such as switching between 80 and 132 columns, and neither engine is always the correct one. Colors were not compared.

**Windows commit size.** Windows also counts memory it sets aside, whether or not it is in use. For a full 200-column tab that was 238 to 353 MB for libghostty-vt after compression, against about 659 MB for alacritty_terminal.
