//! What `bring` is made of: the version, the credits and the licenses.

use crate::recent::{cache_file, replace_file};
use std::io;
use std::process::Command;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const HELP: &str = env!("CARGO_PKG_HOMEPAGE");
pub const COPYRIGHT: &str = "Copyright (c) 2026 Eric Quere";

/// The main libraries, with what they do here and their address.
pub const CREDITS: [(&str, &str, &str); 4] = [
    ("GPUI Kit", "the window", "https://gpui-kit.com"),
    ("Ratatui", "the terminal interface", "https://ratatui.rs"),
    ("Nucleo", "the fuzzy search", "https://github.com/helix-editor/nucleo"),
    ("Lucide", "the icons", "https://lucide.dev"),
];

const LICENSE: &str = include_str!("../LICENSE");
/// Written by `licenses/generate.sh`.
const THIRD_PARTY: &str = include_str!("../THIRD_PARTY_LICENSES");

/// The license of `bring`, then those of everything it is built with.
pub fn licenses() -> String {
    format!("bring_it_here {VERSION}\n{REPOSITORY}\n\n{LICENSE}\n\n{THIRD_PARTY}")
}

/// Shows the licenses in the default text editor.
pub fn open_licenses() -> io::Result<()> {
    let file = cache_file("licenses.txt");
    replace_file(&file, licenses().as_bytes())?;
    let done = Command::new("/usr/bin/open").arg("-t").arg(&file).output()?;
    done.status.success().then_some(()).ok_or_else(|| io::Error::other("no text editor could open the licenses"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_licenses_cover_the_libraries_in_use() {
        let text = licenses();
        assert!(text.contains(COPYRIGHT));
        // Whatever the manifest names must be listed, at the version in use.
        let lock = include_str!("../Cargo.lock");
        let manifest = include_str!("../Cargo.toml");
        let (_, dependencies) = manifest.split_once("[dependencies]\n").unwrap();
        for line in dependencies.lines().take_while(|line| !line.is_empty()) {
            let name = line.split(' ').next().unwrap();
            let versions = lock.split("[[package]]").filter_map(|package| {
                let version = package.trim_start().strip_prefix(&format!("name = \"{name}\"\nversion = \""))?;
                version.split('"').next()
            });
            let is_listed = versions.into_iter().any(|version| text.contains(&format!("  {name} {version}")));
            assert!(is_listed, "{name} is missing: run licenses/generate.sh");
        }
        assert!(text.contains("Lucide Icons and Contributors"));
    }

    #[test]
    fn the_install_commands_name_this_version() {
        let command = format!("--git {REPOSITORY} --tag v{VERSION}");
        for (name, text) in [
            ("README.md", include_str!("../README.md")),
            ("docs/index.html", include_str!("../docs/index.html")),
            ("architecture.md", include_str!("../architecture.md")),
        ] {
            assert!(text.contains(&command), "{name} should install v{VERSION}");
        }
        let rust = env!("CARGO_PKG_RUST_VERSION");
        assert!(include_str!("../README.md").contains(&format!("[Rust](https://rustup.rs) {rust}")));
    }

    #[test]
    #[ignore = "opens the default text editor"]
    fn the_licenses_open_in_an_editor() {
        open_licenses().unwrap();
    }
}
