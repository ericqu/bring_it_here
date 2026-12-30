# bring_it_here

[![CI](https://github.com/ericqu/bring_it_here/actions/workflows/ci.yml/badge.svg)](https://github.com/ericqu/bring_it_here/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ericqu/bring_it_here)](https://github.com/ericqu/bring_it_here/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Pull recent files and folders to where you are, from the keyboard. For macOS.

You are in a folder and need the PDF you just downloaded. Type `bring`, pick it from the list of recent files, and press `Enter`. The file is copied or moved into the folder.

![The bring window: recent files on the left, the items chosen on the right](docs/overlay.png)

- Lists recent files from your home folder and connected drives, found with Spotlight
- Filters by type, size, date and name as you type
- Copies or moves, chosen for each item
- Shows the new name before it runs when a name is already taken
- Undoes the last operation, even after the window has closed
- Runs in a window or in the terminal

**[Read the help](https://ericqu.github.io/bring_it_here/)** for all keys, filters and settings, and for solutions to common problems.

## Install

With [Homebrew](https://brew.sh):

```sh
brew install ericqu/tap/bring
```

With [Rust](https://rustup.rs) 1.91 or later and Apple's command line tools (`xcode-select --install`):

```sh
cargo install --locked --git https://github.com/ericqu/bring_it_here --tag v0.1.0
```

Both build `bring` from source, which takes a few minutes. It is developed on Apple silicon with macOS 27 and tested on macOS 26. Older versions and Intel Macs are untested.

## Use

```sh
bring                 # bring files to the current folder
bring ~/Documents     # bring them to another folder
bring --tui           # stay in the terminal
bring --dry-run       # show the plan and change nothing
bring --undo          # undo the last operation
```

The first time, macOS asks whether your terminal may access folders such as Downloads. [The help lists the permissions](https://ericqu.github.io/bring_it_here/#permissions).

Typing searches. `↓` goes to the list, where these keys apply:

| Key | Action |
|---|---|
| `Space` | Choose the item, or remove it |
| `⇧` tapped alone | Switch the item between Copy and Move (`Ctrl+T` in the terminal) |
| `Enter` | Bring everything chosen, or the highlighted item if nothing is. Right after opening, press it twice |
| `⌘Z` twice | Undo the last operation (`Ctrl+Z` in the terminal) |
| `⌘,` | Settings (`Ctrl+O` in the terminal) |
| `Esc` | Close and change nothing |

Search filters combine with ordinary words: `invoice type:pdf >10mb added:today`

## Open it with a keyboard shortcut

`bring --front-app` uses the folder of the app you are in: the front Finder window, the front Terminal tab, or `~/Downloads` for a web browser. The macOS Shortcuts app provides the hotkey. [The help explains the setup](https://ericqu.github.io/bring_it_here/#shortcut).

## Safety

- A copy gets its final name once it is complete.
- A move to another drive compares every byte before it removes the original. The original stays if anything fails.
- Undoing a move puts the item back. Undoing a copy sends the copy to the Trash. Undo skips an item that has changed since. `bring --forget` drops the last operation from the undo history, so that the one before it can be undone.

Two known limits:

- On FAT and exFAT drives, a file that appears under the same name during the final rename can be overwritten.
- External drives without a Spotlight index are not searched. The list names them when a search finds nothing.

## Development

```sh
cargo test                  # the quick tests
cargo test -- --ignored     # uses disk images, the real Trash, Finder, Terminal and your text editor
cargo run -- --dry-run      # try it and change nothing
```

[architecture.md](architecture.md) records how `bring` behaves and why. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to propose a change.

## Built with

- [GPUI Kit](https://gpui-kit.com) for the window
- [Ratatui](https://ratatui.rs) for the terminal interface
- [Nucleo](https://github.com/helix-editor/nucleo) for the fuzzy search
- [Lucide](https://lucide.dev) for the icons

[THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES) lists every library and its license. `bring --licenses` prints the same list.

## License

[MIT](LICENSE)
