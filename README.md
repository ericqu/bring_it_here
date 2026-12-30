# bring_it_here

Pull recent files and folders to where you are, without leaving the keyboard.

You are in a folder and need the PDF you just downloaded. Type `bring`, pick it from the list of recent files, press `Enter`, and it is copied or moved here.

![The bring window: recent files on the left, the items chosen on the right](docs/overlay.png)

- **Recent files first**, from your home folder and external drives, found with Spotlight.
- **Search as you type**, with filters for type, size and date.
- **Copy or move**, chosen for each item.
- **Never overwrites silently.** If a name is taken, you see the new name before anything happens.
- **Undo**, even after the window has closed.
- **A window or the terminal**, whichever you prefer.

macOS only. This is a working prototype, so try `--dry-run` first if you want to see what it would do.

## Install

You need a recent stable [Rust](https://rustup.rs) (developed with 1.101) and Apple's command line tools (`xcode-select --install`).

```sh
git clone https://github.com/ericqu/bring_it_here.git
cd bring_it_here
cargo install --path . --locked
```

This puts `bring` in `~/.cargo/bin`.

## Use

```sh
bring                 # bring files to the current directory
bring ~/Documents     # or to another folder
bring --tui           # stay in the terminal instead of opening a window
bring --dry-run       # show what would happen, change nothing
bring --undo          # undo the last operation
```

### Keys

Typing searches. `↓` goes to the list, where these keys apply:

| Key | Action |
|---|---|
| `Space` | Choose the item, or remove it |
| `⇧` tapped alone | Switch between Copy and Move |
| `⇧↑` / `⇧↓` | Choose several items |
| `→` / `←` | Go to the chosen items and back |
| `Enter` | Bring everything chosen, or the highlighted item if nothing is |
| `⌘Z` twice | Undo the last operation (with an empty search) |
| `⌘,` | Settings |
| `Esc` | Close without doing anything |

In the terminal, use `Ctrl+T` to switch between Copy and Move, `Ctrl+Z` to undo and `Ctrl+O` to edit the settings file.

### Search filters

Combine them with ordinary text: `invoice type:pdf >10mb added:today`

| Filter | Examples |
|---|---|
| Type | `type:pdf`, `type:image`, `type:folder`; also `archive`, `audio`, `code`, `document`, `video` |
| Size | `>10mb`, `<500kb` |
| Date added | `added:today`, `added:yesterday`, `added:week`, `added:month`, `added:3d` |
| Name | `*.pdf`, `report*` |

`Tab` completes names and filters.

## Open it with a keyboard shortcut

With `--front-app`, `bring` uses the folder of the app you are in:

| App in front | Destination |
|---|---|
| Finder | The folder of the front window |
| Terminal | The current directory of the front tab |
| A web browser | `~/Downloads`, or the `browserFolder` setting |
| Any other app | It asks for a folder |

To set it up with the macOS Shortcuts app:

1. In Shortcuts, open **Settings → Advanced** and turn on **Allow Running Scripts**.
2. Create a shortcut with one **Run Shell Script** action:

   ```sh
   ~/.cargo/bin/bring --front-app >/dev/null 2>&1 &
   ```

3. In the shortcut's details, choose **Add Keyboard Shortcut** and press the keys you want.

macOS asks for permission the first time `bring` needs to ask Finder or Terminal for its folder.

In an editor with its own terminal, such as VS Code, type `bring` in that terminal instead.

## Settings

Press `⌘,` in the window, or edit `~/.config/bring_it_here/settings.jsonc`. The file is created at the first change. The [default settings](src/settings.default.jsonc) list every option with an explanation, including:

- `defaultVerb`: `copy` or `move`
- `onCollision`: `rename` or `skip`
- `terminalInterface`: `true` to stay in the terminal whenever `bring` is launched from one
- `search.days` and `search.exclude`: how far back to look, and what to leave out

## Safety

- A copy only appears under its final name once it is complete.
- A move to another drive compares every byte before removing the original. If anything fails, the original stays.
- Undoing a move puts the file back. Undoing a copy sends the copy to the Trash. A file that has changed since is left alone.

**Known limits**

- On FAT and exFAT drives, a file that appears under the same name at the very moment of the final rename can be overwritten.
- External drives that Spotlight does not index are not searched.

[architecture.md](architecture.md) has the full rules and the reasons behind them.

## Development

```sh
cargo test                  # the quick tests
cargo test -- --ignored     # attaches disk images, uses the real Trash, and asks Finder and Terminal
cargo run -- --dry-run      # try it without changing any file
cargo run --example snapshot docs/overlay.png 860 460 down space down shift-down down right down shift left
```

The last command redraws the image above from sample files.

The window ([src/ui.rs](src/ui.rs)) and the terminal interface ([src/tui.rs](src/tui.rs)) share their behaviour through [src/session.rs](src/session.rs). Files are copied, moved and restored in [src/ops.rs](src/ops.rs).

## License

[MIT](LICENSE)
