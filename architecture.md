# bring_it_here

A keyboard-first macOS utility for pulling files to where you are. Stand in a folder, summon the overlay, pick recent files or folders, and copy or move them here.

This document records behaviour and decisions. Module layout, crates and exact system calls are left to the implementation.

The project is `bring_it_here`; the command is `bring`.

**Status:** first public version. Items marked *(proposed)* or *(on trial)* may still change, and what is missing is listed in section 9.

---

## 1. Flow

1. **Resolve the destination** ("here") and show it prominently.
2. **Open the overlay at once**, with the search field focused and the cached results from last time.
3. **Stream in current results** from Spotlight and merge them into the list.
4. **Build the tray:** each item you pick joins a visible "Bringing here" list with the default verb. The verb can be changed per item.
5. **`Enter` runs the whole tray**, records it for undo, and closes the overlay.

The app is launched per invocation. There is no background process.

---

## 2. Destination

The first rule that matches wins:

1. A path given as an argument.
2. The current directory, when launched from a terminal.
3. When launched by hotkey with `--front-app`, the folder of the app that was in front:
   - **Finder:** the folder of the front window. Views that are not folders, such as Recents, have none.
   - **Terminal (the macOS default):** the current directory of the front tab's shell.
   - **Web browsers:** the `browserFolder` setting, `~/Downloads` by default. The browser's own download setting is not read: macOS protects it.
   - **Other apps:** no rule.
4. Otherwise there is no destination. A folder picker asks for one before the overlay opens, and the overlay says why if an app with a rule could not answer. It never picks one silently. Offering recent destinations is not done yet.

The front app must be identified before the overlay takes focus. Finder and Terminal need the macOS Automation permission, which macOS asks for the first time.

**VS Code** has no rule: type `bring` in its integrated terminal, and rule 2 applies. From outside, the active terminal cannot be told from the others.

### Hotkey

A macOS Shortcut with one *Run Shell Script* action, and a keyboard shortcut of its own:

```sh
~/.cargo/bin/bring --front-app >/dev/null 2>&1 &
```

**Desktop is never a fallback.** Finder reports Desktop when no window is open, so Desktop always needs confirmation: the destination is shown in amber and `Enter` must be pressed twice.

---

## 3. Finding files

- **Contents:** files and folders. Bundles such as `.app` count as one item.
- **Scope:** the home folder and external drives, minus noise (`~/Library`, `.git`, `node_modules`, `target`). The exclusions are configurable. Cloud drives are searched although macOS stores them in `~/Library`: `CloudStorage` (OneDrive, Google Drive, Dropbox and others) and the parts of `Mobile Documents` (iCloud Drive) that Finder shows. Spotlight decides which of their files are found, and leaves out those that the app starting `bring` may not read. The same goes for Downloads, Desktop and Documents, which macOS protects one by one. The search therefore opens these folders and each cloud drive first, which makes macOS ask for permission. For iCloud Drive it also opens `Mobile Documents`, the folder above it, because macOS can allow a single folder and refuse the rest. A line explains why while macOS asks. After a refusal, a line names the folder or drive and the app that lacks the permission, with a shortcut to System Settings. macOS counts `bring` itself as that app when a keyboard shortcut starts it. Excluding the folder or drive removes the line.
- **Order:** most recent first, by **date added** by default. Configurable. macOS dates some files as added in 1970; the date of creation then counts.
- **Period:** the last 30 days by default, or all files. An empty list says which period it covers.
- **Cache first:** the previous results appear immediately, then the last 2 days, then the last 30 days. Each drive's results appear when it answers. Once the home folder is done, the drives have 15 seconds left. Entries that no longer exist are dropped. Until the first key or click the highlight stays on the newest item; after that, new results never move it to another item.
- **Left out:** items already in the destination, and folders that contain it. When nothing else matches, the list says that the item is already there.
- **Unindexed drives:** external drives are often not indexed by Spotlight. The list names them when nothing matches. If the startup disk itself cannot be searched, the overlay says so and keeps the previous results. Scanning unindexed drives directly is not done.

### Search

Free text matches names fuzzily. Filters are typed in the same field:

```text
invoice type:pdf >10mb added:today
```

Filters cover type, size, date and name pattern. `Tab` completes file names, folders and filter names.

---

## 4. Tray and verbs

- The default verb is **Copy**. Configurable.
- Each tray item shows its own verb. Change it with the mouse or a key.
- **Name collisions** are highlighted in amber before anything runs. The default is to rename (`file 2.ext`). Configurable.
- If the tray is empty, `Enter` acts on the highlighted item with the default verb. A second `Enter` is needed if its name is taken, or if the user has not typed, moved or clicked to get to it: right after opening, the highlight is only on the newest item of the last launch.
- If nothing at all could be brought, the overlay stays open and says why.
- The tray cannot be changed while its items are being brought.

### Keys *(on trial)*

Keys depend on where the focus is, so that `Space` can still be typed in a search. `Space` is confirmed. `⇧` replaced `-`, which did not feel right, and is on trial.

| Focus | Key | Action |
|---|---|---|
| Search | typing | Filter the list |
| Search | `Tab` | Complete |
| Search | `↓` | Go to the list |
| List | `Space` | Add to or remove from the tray |
| List or tray | `⇧` tapped alone | Switch the item between Copy and Move |
| List | `⇧` tapped on an unchosen item | Add it with the other verb |
| List | `→` | Go to the tray (`←` returns) |
| Tray | `Space` | Remove the item |
| List | `⇧↑` / `⇧↓` | Add several items |
| List | any letter | Return to search and type it |
| Any | `Enter` | Bring everything in the tray, or the highlighted item |
| Any | `⌘Z` | Undo the last operation, if the search field is empty |
| Any | `⌘,` | Open the settings screen |
| Any | `Esc` | Close without doing anything |

### In the terminal

`bring --tui` stays in the terminal instead of opening the window. The `terminalInterface` setting makes that the default when `bring` is launched from a terminal; the hotkey always opens the window. It is off by default.

Both interfaces share the list, the tray and what keys do (`session.rs`), so they behave alike. The differences:

| Window | Terminal | Why |
|---|---|---|
| `⇧` tapped alone | `Ctrl+T` | Terminals do not report a modifier on its own. A `toggleVerb` bound to an ordinary key works as it is |
| `⌘Z` | `Ctrl+Z` | `⌘` belongs to the terminal app. The search text does not matter here |
| `⌘,` | `Ctrl+O` | Closes `bring` and opens `settings.jsonc`: there is no settings screen |
| Mouse | none | Selecting text keeps working |

`Ctrl+C` closes too. `⇧↑` / `⇧↓` work only if the terminal app passes them on. Pasted text goes to the search, and its line breaks never count as `Enter`. Control characters in file names are not shown.

---

## 5. Safety rules

Several of these rules come from bugs reported against the Rust `cp` and `mv` of uutils (reviewed 2026-12-29).

- **Dry run:** `--dry-run` shows the plan and changes nothing; the overlay then says DRY RUN in amber.
- Never overwrite silently.
- A copy is made in a hidden `.bring-….partial` folder in the destination, checked, then renamed into place in one step that cannot overwrite. Only the user can open that folder while the copy is being made. If `bring` is killed midway, that folder may remain; it is safe to delete.
- A move on the same drive is a single rename. A move to another drive copies, compares every byte, waits until the copy is stored, and only then removes the source. If anything fails, the source stays.
- A move to another drive is refused before anything is copied if the source could not be removed whole: a file locked in Finder, a read-only folder, or an access list that forbids deletion, as on `~/Documents` and `~/Downloads`. Otherwise the source would be left half removed.
- If the source changes while it is being copied to another drive, or the copy cannot be confirmed as stored, the source is kept and the overlay says so. The item then counts as copied: undo sends the copy to the Trash.
- Names are checked again at the last moment. One that was taken since the plan was shown is handled like any other collision.
- A whole drive cannot be brought.
- Never put a folder inside itself.
- If a folder and something inside it are both selected, the folder covers both, unless the folder itself is skipped.
- A renamed item keeps its extension, and so does a bundle such as `Song.logicx`. A name that would get longer than 255 characters loses the end of its stem.
- If a name cannot be checked, as in a folder that may not be searched, the item fails.
- Control characters in names are replaced in everything that is printed: they could give orders to the terminal.
- Moving an item to the folder it is already in does nothing.
- Folders are compared as folders, not by their paths: `/System/Volumes/Data/Users/…` is the same folder as `/Users/…`.
- A symlink is brought as a symlink, even one that leads nowhere.
- Named pipes and sockets cannot be copied. An item that contains one fails, and the reason names it. Moving it on the same drive works.
- Preserve permissions, ACLs, timestamps, tags and other metadata, on folders as well as files. Hard links inside a copied folder become separate files, including in a move to another drive.
- If one item fails, carry on with the others. The overlay stays open with the reason and the items that failed; `Enter` tries them again. `Esc` stops after the current item.
- **Known issue:** FAT and exFAT drives cannot rename without overwriting, so the name is checked just before the rename. Something that appears in that instant is overwritten.
- FAT and exFAT drives cannot keep permissions. macOS keeps tags there in hidden `._name` files, which may remain next to the file when it comes back.

### Undo

- Each operation is written to a log on disk, because the app has exited by the time undo is needed.
- `⌘Z` in the overlay, with an empty search field, says what would be undone; a second `⌘Z` does it. `bring --undo` does it from the command line; `bring --undo --dry-run` only says what it would do. `bring --undo` ends with status 1 if anything was left.
- Undo goes back one operation at a time.
- If the log cannot be written, nothing is started.
- Undoing a move puts the item back. Undoing a copy sends the copy to the Trash.
- Undo refuses, item by item, if the file has changed or its original place is taken. In the second case, or if a drive is missing, it can be tried again later.
- An operation that cannot be undone must not block the ones before it. `⌘Z` then offers to drop it from the history, and `bring --forget` does it from the command line. The files stay as they are.

---

## 6. Settings

### Settings screen

`⌘,` opens a settings screen in the style of VS Code, inside the overlay: categories on the left, a search field, and a control for each setting. Items already chosen are kept. `Esc`, `⌘,` or *Done* returns to the list.

- Each change applies and is saved at once.
- The *About* page shows the version, the credits and links to the help and the source. `bring --licenses` prints the licenses of everything the program contains.
- Keys are changed by clicking the binding and pressing the new key.
- A change that makes no sense, such as a key already in use, is refused with the reason.

### Settings file

The screen edits `~/.config/bring_it_here/settings.jsonc`, a commented JSON file that can also be edited by hand (*Edit settings.jsonc* opens it in VS Code, or in the default text editor).

- The file is created at the first change. After that only the changed values are rewritten: comments and layout stay.
- A JSON schema beside it gives completion and validation in the editor.
- If the file has a mistake, the overlay says so, uses the defaults, and never writes to the file.

```jsonc
{
  "defaultVerb": "copy",          // copy | move
  "recency": "dateAdded",         // dateAdded | dateModified | dateCreated
  "onCollision": "rename",        // rename | skip
  "confirmDestinations": ["~/Desktop"],
  "browserFolder": "~/Downloads", // the destination in web browsers
  "terminalInterface": false,     // true: stay in the terminal when launched from one
  "search.days": 30,
  "search.allFiles": false,       // true: ignore search.days
  "search.externalDrives": true,
  "search.exclude": ["~/Library", "node_modules", "target"],
  "fontFamily": "system",         // SF Pro, or any installed font
  "fontSize": 13,                 // 10 to 20
  "keybindings": {
    "choose": "space",
    "toggleVerb": "shift"
  }
}
```

Exclusions are paths, or names that are left out everywhere. Hidden files are always left out. The other keys, sorting by date last opened, and asking on each collision are not configurable yet.

### Font

SF Pro, the system font, by default. The font and its size are the user's choice; a font that is not installed falls back to SF Pro. SF Compact was tried and set aside. It is legible at small sizes but not narrower: the same text measured 1.5–2.5% wider than in SF Pro. *SF Compact Text* was the narrowest of the three. Density comes from the text size: rows and controls scale with it.

### Window

The overlay can be resized, down to 560 × 300, and opens at the size it last had, in the centre of the screen.

The divider between the list and the tray can be dragged. It keeps its proportion when the window is resized, and is remembered. As in Finder's columns, a double-click makes the tray just wide enough for its longest name; with an empty tray it restores the default.

---

## 7. Technology

Rust with `gpui-kit` for the window and `ratatui` for the terminal. The choice is made before `gpui` starts, so neither slows the other: with the terminal interface added, the time until the window is on screen went from a median of 461 ms to 463 ms (14 launches each, taken in turn), which is noise. This is measured from outside, so it is longer than the first frame below.

### Launch test (2026-12-21)

Release build of a small `gpui-kit` 1.1.0 overlay: focused search field and a 200-row list. It builds without full Xcode.

| Measure | Result |
|---|---|
| Process start to first frame, warm (median of 10) | 148 ms (144–157) |
| Same, first run after building | 845 ms |
| Spotlight "added in the last 7 days" query | 0.6–0.9 s |
| Prototype: last 2 days, with file details | 0.7–1.1 s |
| Prototype: last 30 days, with file details | 2.8 s |
| Prototype: loading 500 cached items | 3 ms |
| 0.1.1, last 30 days: first results, complete list (6,300 items) | 2.4 s, 4.9 s |
| 0.1.1, all files: first results, complete list (101,400 items) | 2.3 s, 15 s |
| Asking Finder for its front folder, warm | about 0.24 s |

Launch-per-invocation is therefore viable. The Spotlight calls must run in the background, after the window opens. Finder is asked while the app starts, and the window opens when it has answered. Not yet measured: the time a hotkey launcher adds, and launch after a reboot.

---

## 8. Distribution

- **Homebrew:** a formula in the personal tap `ericqu/homebrew-tap`, with a prebuilt package for Apple silicon with macOS 26 or later. Elsewhere it builds from the source of a release.
- **Cargo:** `cargo install --locked --git https://github.com/ericqu/bring_it_here --tag v0.1.1`. The Rust version it needs is in `Cargo.toml`.
- There is no prebuilt app. Shipping one would need signing and notarization.

A built program must come with the notices of its libraries. `licenses/generate.sh` collects them in `THIRD_PARTY_LICENSES`, which is part of the program. It is read only when asked for, so it adds nothing to the launch. CI fails if the list is out of date.

The help is `docs/index.html`, published with GitHub Pages.

---

## 9. Milestones

0. **Interface (done):** real recent files, search, filters, completion, tray, collisions, settings screen (`⌘,`), resizable window. Not yet: Quick Look, scanning of unindexed drives.
1. **Real operations (done):** copy, move, undo.
2. **Overlay (done):** cached list, streaming results, tray, collisions.
3. **Filters, completion and settings** (done).
4. **Hotkey:** front-app destination, launched from Shortcuts (done). The hotkey itself belongs to macOS Shortcuts or a similar launcher, since the app is not resident.

---

## 10. Open questions

- Do the focus-dependent keys in section 4 feel right in use?
- Is the second `Enter` right after opening worth its extra key?
- How much delay does Shortcuts add to the hotkey? It works, but has not been measured.
