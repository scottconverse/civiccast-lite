#!/bin/sh
# Build on the target architecture with the locked Rust binaries and upstream runtime package.
set -eu
test "$#" = 5 || { echo "usage: build.sh BINARY_DIR GST_RUNTIME_PKG VERSION SOURCE_COMMIT OUTPUT_PKG" >&2; exit 2; }
tools_dir=$(cd "$(dirname "$0")" && pwd)
bin=$(cd "$1" && pwd)
runtime=$2
version=$3
commit=$4
out=$5
case "$version" in ''|*[!0-9.]*|.*|*.) exit 2;; esac
case "$commit" in *[!0-9a-f]*) echo "SOURCE_COMMIT must be lowercase hex: $commit" >&2; exit 2;; esac
test "${#commit}" -eq 40 || { echo "SOURCE_COMMIT must be a full 40-character commit: $commit" >&2; exit 2; }
source_ref=${SOURCE_REF:-local}
case "$source_ref" in ''|*[!A-Za-z0-9._/-]*) echo "SOURCE_REF contains unsupported characters: $source_ref" >&2; exit 2;; esac
workflow_run=${BUILD_WORKFLOW_RUN:-local}
case "$workflow_run" in ''|*[!0-9A-Za-z-]*) echo "BUILD_WORKFLOW_RUN contains unsupported characters: $workflow_run" >&2; exit 2;; esac
test "$(uname -s)" = Darwin
test "$(shasum -a 256 "$runtime" | cut -d' ' -f1)" = a8eb366c59b7e9e5dc049848fed6bcd203a8878aa7517c051639fda78797c6ad
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
root="$stage/root"
app="$root/Library/Application Support/CivicCast Lab/app"
mkdir -p "$app/bin" "$app/media" "$app/licenses" "$root/Library/LaunchDaemons"
install -m 0644 "$tools_dir/../../LICENSE" "$app/LICENSE"
install -m 0644 "$tools_dir/../../THIRD-PARTY-NOTICES.md" "$app/THIRD-PARTY-NOTICES.md"
licenses_src="$tools_dir/../licenses/gstreamer"
test -f "$licenses_src/INVENTORY.txt" || { echo "missing vendored license inventory: $licenses_src/INVENTORY.txt" >&2; exit 1; }
cp -R "$licenses_src/." "$app/licenses/"
test -f "$app/licenses/INVENTORY.txt"
cat > "$app/BUILD-PROVENANCE.txt" <<EOF
product: CivicCast Lite
package_version: $version
source_commit: $commit
source_ref: $source_ref
build_platform: macOS arm64
build_timestamp_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)
build_workflow_run: $workflow_run
EOF
test "$(sed -n 's/^source_commit: //p' "$app/BUILD-PROVENANCE.txt")" = "$commit"
pkgutil --expand-full "$runtime" "$stage/upstream"
for pkg in "$stage/upstream"/*.pkg; do
    case "$(basename "$pkg")" in osx-framework-*) continue;; esac
    if test -d "$pkg/Payload"; then ditto "$pkg/Payload" "$app/media"; fi
done
for exe in channel-worker stationd; do
    install -m 755 "$bin/$exe" "$app/bin/$exe"
    # Replace all SDK build paths so the installed executable uses the bundled libraries.
    otool -l "$app/bin/$exe" | awk '/cmd LC_RPATH/{r=1;next}r&&$1=="path"{print $2;r=0}' |
    while IFS= read -r old; do install_name_tool -delete_rpath "$old" "$app/bin/$exe"; done
    install_name_tool -add_rpath '@executable_path/../media/lib' "$app/bin/$exe"
    codesign --force --sign - "$app/bin/$exe"
done
install -m 755 "$tools_dir/service.sh" "$app/bin/start-station"
install -m 644 "$tools_dir/org.civiccast.lab.plist" "$root/Library/LaunchDaemons/"
plutil -lint "$root/Library/LaunchDaemons/org.civiccast.lab.plist"
mkdir "$stage/scripts"
install -m 755 "$tools_dir/scripts/preinstall" "$tools_dir/scripts/postinstall" "$stage/scripts/"
pkgbuild --root "$root" --scripts "$stage/scripts" --ownership recommended     --identifier org.civiccast.lab.station --version "$version" --install-location / "$out"
