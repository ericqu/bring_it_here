# bring_it_here

[![CI](https://github.com/ericqu/bring_it_here/actions/workflows/ci.yml/badge.svg)](https://github.com/ericqu/bring_it_here/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ericqu/bring_it_here)](https://github.com/ericqu/bring_it_here/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

`bring` collects recent files from across your Mac into one folder.

Mac apps save files in different places. Browser downloads go to Downloads, screenshots to the Desktop, and documents to whichever folder you last used in each app. To send five of them by email or share them as one folder, you first have to find each one in Finder.

With `bring`, you go to the folder that should receive them and pick the files from a single list, newest first. Each one is copied or moved there.

![The bring window: a search for kitchen finds four recent files in four folders, all chosen for one folder](docs/overlay.png)

- Lists recent files and folders from your home folder, iCloud Drive and connected drives, found with Spotlight
- Covers the last 30 days, or [all your files](https://ericqu.github.io/bring_it_here/#all-files) with a setting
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

This installs a prebuilt `bring` on Apple silicon with macOS 26 or later. On other Macs, Homebrew builds it from source.

With [Rust](https://rustup.rs) 1.91 or later and Apple's command line tools (`xcode-select --install`):

```sh
cargo install --locked --git https://github.com/ericqu/bring_it_here --tag v0.1.1
```

Building from source takes a few minutes. `bring` is developed on Apple silicon with macOS 27 and tested on macOS 26. Older versions and Intel Macs are untested.

## Use

```sh
bring                 # bring files to the current folder
bring ~/Documents     # bring them to another folder
bring --tui           # stay in the terminal
bring --dry-run       # show the plan and change nothing
bring --undo          # undo the last operation
```

The first time, macOS asks whether your terminal may access places such as Downloads and iCloud Drive. Allow the ones whose files you want listed. [Permissions](#permissions) has the details.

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

`bring --front-app` uses the folder of the app you are in: the front Finder window, the front Terminal tab, or `~/Downloads` for a web browser. For any other app, a folder picker opens.

The macOS Shortcuts app provides the hotkey:

1. Run `which bring` in a terminal and note the path.
2. In Shortcuts, open **Settings → Advanced** and turn on **Allow Running Scripts**.
3. Create a shortcut with one **Run Shell Script** action. Use the path from step 1:

   ```sh
   /opt/homebrew/bin/bring --front-app >/dev/null 2>&1 &
   ```

4. In the shortcut's details, choose **Add Keyboard Shortcut** and press the keys you want.
5. Open a Finder window and press the keys. Allow `bring` to control Finder, then to access iCloud Drive and the other places macOS asks about.

## Permissions

macOS gives permissions to the app that starts `bring`. Terminal and Visual Studio Code each need their own. With a keyboard shortcut, they belong to `bring` itself, even if your terminal already has them.

| Page in System Settings → Privacy & Security | What it allows |
|---|---|
| **Files & Folders** | Listing and copying your files in Downloads, Desktop, Documents, cloud drives and external drives |
| **Automation** | Asking Finder or Terminal which folder is open, for `bring --front-app` |

macOS asks once and remembers the answer. To change it, open the page, find the app that starts `bring` (or `bring` itself), and turn the permission on or off. Then quit that app and open it again.

If Downloads, Desktop, Documents or a cloud drive cannot be read, a line in `bring` names the place and the app that needs the permission, with a button that opens Files & Folders.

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
