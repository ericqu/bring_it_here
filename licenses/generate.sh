#!/bin/bash
# Writes THIRD_PARTY_LICENSES. Run it after changing or updating the dependencies.
# Needs `cargo install cargo-about --version 0.8.2 --locked --features cli`.
set -euo pipefail
cd "$(dirname "$0")/.."

out=$(mktemp)
trap 'rm -f "$out"' EXIT
cat > "$out" <<'TEXT'
Third-party software in bring_it_here

bring_it_here is built with the libraries listed below, each with its license.
Their source code, including that of the libraries under the Mozilla Public
License 2.0, is available from https://crates.io and the addresses below.

TEXT
cargo about generate --config licenses/about.toml licenses/template.hbs >> "$out"

# Notices that cargo-about leaves out: they come with a library, beside its own license.
cargo metadata --format-version 1 --locked --filter-platform aarch64-apple-darwin |
    python3 -c '
import json, pathlib, sys
data = json.load(sys.stdin)
names = {node["id"] for node in data["resolve"]["nodes"]}
for package in sorted(data["packages"], key=lambda package: (package["name"], package["version"])):
    if package["id"] not in names or not package["source"]:
        continue
    folder = pathlib.Path(package["manifest_path"]).parent
    for file in sorted(folder.iterdir()):
        name = file.name.upper()
        if name.startswith("NOTICE") or name in ("LICENSE-LUCIDE", "LICENSE-THIRD-PARTY", "LICENSE-WHATWG"):
            print("=" * 80)
            print("Notice that comes with", package["name"], package["version"], "(" + file.name + ")")
            print("-" * 80 + "\n")
            print(file.read_text().strip() + "\n")
' >> "$out"
# Plain line ends, and none trailing.
tr -d '\r' < "$out" | sed 's/[[:space:]]*$//' > THIRD_PARTY_LICENSES
