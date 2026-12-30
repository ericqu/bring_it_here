# Contributing

`bring` is a small personal tool, shaped by its author's habits. Bug reports and fixes are welcome.

For a new feature or a changed key, open an issue before you write code. Some good ideas will be declined to keep the tool small. The MIT license lets you keep them in a fork.

## Reporting a bug

Use the [bug form](https://github.com/ericqu/bring_it_here/issues/new?template=bug.yml). A bug that loses or damages a file has priority over everything else.

## Changing the code

You need Rust 1.91 or later and Apple's command line tools (`xcode-select --install`).

```sh
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --lib ops -- --ignored     # disk images and the real Trash; run it after changing src/ops.rs
```

- [architecture.md](architecture.md) records the expected behaviour. Update it in the same pull request when the behaviour changes.
- Anything both interfaces share belongs in `src/session.rs`.
- After changing the dependencies, run `licenses/generate.sh`.
- After changing the version in `Cargo.toml`, change it in the install commands too. A test names the files.
- To redraw the picture in the README from sample files:

  ```sh
  cargo run --example snapshot docs/overlay.png 860 460 down space down shift-down down right down shift left
  ```

The help page is one hand-written file, `docs/index.html`.
