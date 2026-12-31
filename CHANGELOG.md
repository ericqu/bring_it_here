# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version can change settings or keys.

## Unreleased

- If macOS does not allow Downloads, Desktop or Documents to be read, `bring` says so and opens the right page of System Settings

## 0.1.1 - 2026-12-31

- Files in iCloud Drive are listed, including those in the folders of apps such as Pages
- Files in OneDrive, Google Drive, Dropbox and other cloud drives are listed if Spotlight finds them
- `search.allFiles` lists every file, whatever its age
- When nothing matches, the list says which period it covers, and whether a matching file is already in the folder
- If macOS does not allow a cloud drive to be read, `bring` says so and opens the right page of System Settings
- Files that macOS wrongly dates as added in 1970 are sorted by their creation date

## 0.1.0 - 2026-12-31

The first public version.

- Window with recent files, fuzzy search, filters and completion
- Copy and move with name-collision warnings, dry run and undo
- `--forget`, to drop an operation that cannot be undone
- Terminal interface with `--tui` or the `terminalInterface` setting
- `--front-app` for a hotkey: takes the folder from Finder, Terminal or a web browser
- Settings screen, and a commented `settings.jsonc` file
- About page and `--licenses`
