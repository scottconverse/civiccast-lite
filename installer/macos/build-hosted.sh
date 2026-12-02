#!/bin/sh
set -eu

die() { printf '%s\n' "$*" >&2; exit 1; }

[ "$#" -eq 2 ] || die "usage: $0 VERSION ABSOLUTE_OUTPUT_DIR"
version=$1
out=$2

case "$version" in
    ''|*[!0-9.]*|.*|*.|*..*) die "invalid VERSION: $version" ;;
esac

case "$version" in
    *.*.*.*.*) die "VERSION must have exactly four decimal components: $version" ;;
esac

case "$version" in
    *.*.*.*) ;;
    *) die "VERSION must have exactly four decimal components: $version" ;;
esac

case "$out" in
    /*) ;;
    *) die "ABSOLUTE_OUTPUT_DIR must be absolute: $out" ;;
esac
mkdir -p "$out"

commit=${SOURCE_COMMIT:-${GITHUB_SHA:-}}
case "$commit" in
    *[!0-9a-f]*) die "SOURCE_COMMIT must be lowercase hex: $commit" ;;
esac
[ "${#commit}" -eq 40 ] || die "SOURCE_COMMIT must be a full 40-character commit: $commit"
export SOURCE_COMMIT="$commit"
export SOURCE_REF="${SOURCE_REF:-${GITHUB_REF:-local}}"
export BUILD_WORKFLOW_RUN="${BUILD_WORKFLOW_RUN:-${GITHUB_RUN_ID:-local}}"

pkg_name="CivicCast-Lite-$version-arm64-${commit%"${commit#?????????}"}.pkg"
pkg="$out/$pkg_name"
sha_file="$out/SHA256SUMS.txt"
if [ -e "$pkg" ] || [ -L "$pkg" ]; then
    die "output package already exists: $pkg"
fi
if [ -e "$sha_file" ] || [ -L "$sha_file" ]; then
    die "output checksum file already exists: $sha_file"
fi

[ "$(uname -s)" = Darwin ] || die "macOS required"
[ "$(uname -m)" = arm64 ] || die "Apple Silicon required"
case "$(sw_vers -productVersion)" in
    15.*) ;;
    *) die "macOS 15 required" ;;
esac

script_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
root=$(CDPATH= cd "$script_dir/../.." && pwd)

build=$(mktemp -d "${TMPDIR:-/tmp}/build-hosted.XXXXXX")
trap 'rm -rf "$build"' 0
trap 'exit 1' HUP INT TERM

prefix="$build/gstreamer"
runtime=gstreamer-1.0-1.28.6-universal.pkg
devel=gstreamer-1.0-devel-1.28.6-universal.pkg
mkdir -p "$prefix"

curl -fL --retry 2 "https://gstreamer.freedesktop.org/data/pkg/osx/1.28.6/$runtime" -o "$build/$runtime"
curl -fL --retry 2 "https://gstreamer.freedesktop.org/data/pkg/osx/1.28.6/$devel" -o "$build/$devel"

(
    cd "$build"
    printf '%s  %s\n' 'a8eb366c59b7e9e5dc049848fed6bcd203a8878aa7517c051639fda78797c6ad' "$runtime" | shasum -a 256 -c -
    printf '%s  %s\n' '177b1428d0f47b844e7bff2aeeb22047686d802eba21580dab52f4a6fe1dcf02' "$devel" | shasum -a 256 -c -
)

for sdk in "$runtime" "$devel"; do
    expanded="$build/$sdk.expanded"
    pkgutil --expand-full "$build/$sdk" "$expanded"
    for part in "$expanded"/*.pkg; do
        case "$(basename "$part")" in
            osx-framework-*) continue ;;
        esac
        if [ -d "$part/Payload" ]; then
            ditto "$part/Payload" "$prefix"
        fi
    done
    rm -rf "$expanded"
done

export PATH="$prefix/bin:$HOME/.cargo/bin:$PATH"
export DYLD_LIBRARY_PATH="$prefix/lib"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export GST_PLUGIN_SYSTEM_PATH_1_0="$prefix/lib/gstreamer-1.0"
export GST_PLUGIN_SCANNER="$prefix/libexec/gstreamer-1.0/gst-plugin-scanner"
export GST_REGISTRY="$build/registry.bin"
export CARGO_HOME="$build/cargo-home"
export CARGO_TARGET_DIR="$build/target"
export CARGO_INCREMENTAL=0
export RUSTFLAGS="-C link-arg=-Wl,-rpath,$prefix/lib -L native=$prefix/lib"

cd "$root"

test "$(pkg-config --modversion gstreamer-1.0)" = 1.28.6
cargo +1.100.0 --version >/dev/null
cargo +1.100.0 build --locked --release --jobs 3 -p stationd -p channel-worker

built_pkg="$build/$pkg_name"
(
    cd "$root"
    sh installer/macos/build.sh "$CARGO_TARGET_DIR/release" "$build/$runtime" "$version" "$commit" "$built_pkg"
)

validate="$build/validate.pkg"
rm -rf "$validate"
pkgutil --expand "$built_pkg" "$validate"

found=0
for pi in "$validate/PackageInfo" "$validate"/*/PackageInfo; do
    [ -f "$pi" ] || continue
    identifier=$(xmllint --xpath 'string(/pkg-info/@identifier)' "$pi") || die "bad package metadata: $pi"
    pi_version=$(xmllint --xpath 'string(/pkg-info/@version)' "$pi") || die "bad package metadata: $pi"
    [ "$identifier" = org.civiccast.lab.station ] || die "unexpected package identifier in $pi: $identifier"
    [ "$pi_version" = "$version" ] || die "unexpected package version in $pi: $pi_version"
    found=1
done
[ "$found" -eq 1 ] || die "package has no PackageInfo metadata"
if [ -f "$validate/Distribution" ]; then
    grep -q '<installer-gui-script' "$validate/Distribution" || die "bad Distribution metadata"
fi
rm -rf "$validate"

# The payload must carry the build identity and the vendored component licenses, so a
# packaging change cannot silently drop either of them.
payload="$build/payload"
rm -rf "$payload"
pkgutil --expand-full "$built_pkg" "$payload"
provenance=$(find "$payload" -type f -name 'BUILD-PROVENANCE.txt' -path '*app/*')
[ -n "$provenance" ] || die "payload has no BUILD-PROVENANCE.txt"
[ "$(printf '%s\n' "$provenance" | grep -c .)" -eq 1 ] || die "payload has more than one BUILD-PROVENANCE.txt"
[ "$(sed -n 's/^source_commit: //p' "$provenance")" = "$commit" ] || die "BUILD-PROVENANCE.txt does not record $commit"
[ "$(sed -n 's/^package_version: //p' "$provenance")" = "$version" ] || die "BUILD-PROVENANCE.txt does not record version $version"

licenses_src="$script_dir/../licenses/gstreamer"
inventory=$(find "$payload" -type f -path '*app/licenses/INVENTORY.txt')
[ -n "$inventory" ] || die "payload has no vendored license inventory"
[ "$(printf '%s\n' "$inventory" | grep -c .)" -eq 1 ] || die "payload has more than one license inventory"
licenses_dir=$(dirname "$inventory")
staged=$(find "$licenses_src" -type f | wc -l | tr -d ' ')
shipped=$(find "$licenses_dir" -type f | wc -l | tr -d ' ')
[ "$staged" = "$shipped" ] || die "packaged license files ($shipped) do not match the vendored tree ($staged)"
awk -F'|' '$1 !~ /^#/ && NF == 2 { print $1 }' "$licenses_dir/INVENTORY.txt" > "$build/inventoried-components.txt"
[ -s "$build/inventoried-components.txt" ] || die "license inventory lists no components"
while IFS= read -r component; do
    [ -d "$licenses_dir/$component" ] || die "license directory is missing from the package: $component"
    [ -n "$(ls -A "$licenses_dir/$component")" ] || die "license directory is empty in the package: $component"
done < "$build/inventoried-components.txt"

gst_dir=$(find "$payload" -type d -path '*app/media/lib/gstreamer-1.0')
[ -n "$gst_dir" ] || die "payload has no GStreamer plugin directory"
[ "$(printf '%s\n' "$gst_dir" | grep -c .)" -eq 1 ] || die "payload has more than one GStreamer plugin directory"
find "$gst_dir" -maxdepth 1 -type f -name '*.dylib' -exec basename {} \; | sort > "$build/plugins-actual.txt"
sed -e '/^#/d' -e '/^$/d' "$licenses_dir/PLUGIN-INVENTORY.txt" | sort > "$build/plugins-inventory.txt"
comm -23 "$build/plugins-actual.txt" "$build/plugins-inventory.txt" > "$build/plugins-unmapped.txt"
if [ -s "$build/plugins-unmapped.txt" ]; then
    die "payload plugins without a license inventory entry: $(tr '\n' ' ' < "$build/plugins-unmapped.txt")"
fi
comm -13 "$build/plugins-actual.txt" "$build/plugins-inventory.txt" > "$build/plugins-missing.txt"
if [ -s "$build/plugins-missing.txt" ]; then
    die "inventoried plugins missing from the payload: $(tr '\n' ' ' < "$build/plugins-missing.txt")"
fi
printf 'license inventory: %s components, %s plugin files, %s files total\n' \
    "$(tr -d ' ' < "$build/inventoried-components.txt" | grep -c .)" \
    "$(grep -c . "$build/plugins-actual.txt")" \
    "$shipped"
rm -rf "$payload"

mv "$built_pkg" "$pkg"

hash=$(shasum -a 256 "$pkg" | awk '{print $1}')
printf '%s  %s\n' "$hash" "$(basename "$pkg")" > "$sha_file"
(
    cd "$out"
    shasum -a 256 -c SHA256SUMS.txt
)
