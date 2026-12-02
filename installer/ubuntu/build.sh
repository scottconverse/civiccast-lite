#!/bin/sh
# Package a native build with its matching, relocatable GStreamer 1.28.6 runtime.
set -eu
test "$#" = 6 || { echo "usage: build.sh BIN_DIR RUNTIME_TAR RUNTIME_SHA256 VERSION SOURCE_COMMIT OUTPUT_DEB" >&2; exit 2; }
test "$(uname -s)" = Linux
here=$(cd "$(dirname "$0")" && pwd)
bin=$(realpath "$1")
archive=$(realpath "$2")
version=$4
commit=$5
output=$(realpath -m "$6")
printf '%s  %s\n' "$3" "$archive" | sha256sum --check --status
dpkg --validate-version "$version"
case "$commit" in ''|*[!0-9a-f]*) echo "SOURCE_COMMIT must be lowercase hex: $commit" >&2; exit 2;; esac
test "${#commit}" -eq 40 || { echo "SOURCE_COMMIT must be a full 40-character commit: $commit" >&2; exit 2; }
source_ref=${SOURCE_REF:-local}
case "$source_ref" in ''|*[!A-Za-z0-9._/-]*) echo "SOURCE_REF contains unsupported characters: $source_ref" >&2; exit 2;; esac
workflow_run=${BUILD_WORKFLOW_RUN:-local}
case "$workflow_run" in ''|*[!0-9A-Za-z-]*) echo "BUILD_WORKFLOW_RUN contains unsupported characters: $workflow_run" >&2; exit 2;; esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root="$work/package"
app="$root/usr/lib/civiccast-lab"
media="$app/runtime/gstreamer"
doc="$root/usr/share/doc/civiccast-lab"
install -d "$root/DEBIAN" "$root/usr/lib/systemd/system" "$media"
install -d "$doc"
install -m 0644 "$here/../../LICENSE" "$doc/LICENSE"
install -m 0644 "$here/../../THIRD-PARTY-NOTICES.md" "$doc/THIRD-PARTY-NOTICES.md"
cat > "$doc/BUILD-PROVENANCE.txt" <<EOF
product: CivicCast Lite
package_version: $version
source_commit: $commit
source_ref: $source_ref
build_platform: Ubuntu 26.04 amd64
build_timestamp_utc: $(date -u +%Y-%m-%dT%H:%M:%SZ)
build_workflow_run: $workflow_run
EOF
test "$(sed -n 's/^source_commit: //p' "$doc/BUILD-PROVENANCE.txt")" = "$commit"
tar -xf "$archive" -C "$media" --no-same-owner
for exe in stationd channel-worker; do install -m 755 "$bin/$exe" "$app/$exe"; done
export LD_LIBRARY_PATH="$media/lib"
export GST_PLUGIN_SYSTEM_PATH_1_0="$media/lib/gstreamer-1.0"
export GST_PLUGIN_SCANNER="$media/libexec/gstreamer-1.0/gst-plugin-scanner"
export GST_REGISTRY="$work/registry.bin"
test -x "$GST_PLUGIN_SCANNER"
test "$("$media/bin/gst-inspect-1.0" --version | sed -n 's/^GStreamer //p')" = 1.28.6
for factory in openh264enc mpegtsmux hlssink2 rtmp2sink; do "$media/bin/gst-inspect-1.0" "$factory" >/dev/null; done
for exe in stationd channel-worker; do
    ldd "$app/$exe" >"$work/ldd"
    if grep -q 'not found' "$work/ldd"; then cat "$work/ldd" >&2; exit 1; fi
done
install -m 644 "$here/civiccast-lab.service" "$root/usr/lib/systemd/system/"
install -m 755 "$here/bootstrap" "$app/bootstrap"
for script in postinst prerm postrm; do install -m 755 "$here/$script" "$root/DEBIAN/$script"; done
cat > "$root/DEBIAN/control" <<EOF
Package: civiccast-lab
Version: $version
Architecture: $(dpkg --print-architecture)
Maintainer: CivicCast Lab
Depends: systemd, init-system-helpers, adduser, ca-certificates, libgdk-pixbuf-2.0-0, glib-networking, libsqlite3-0, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-libav, gstreamer1.0-x
Description: CivicCast Lab multi-channel station and playout workers
EOF
dpkg-deb --root-owner-group --build "$root" "$output"
sha256sum "$output"
