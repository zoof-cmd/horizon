#!/usr/bin/env bash
# Builds the Armorizon APK on Linux (and macOS) from the sources in this tree.
#
# Mirrors packaging/android/Build-Apk.ps1, which stays the Windows path. Requires:
#   ANDROID_HOME     Android SDK with platforms/android-36 and build-tools/36.0.0
#   ANDROID_NDK_HOME NDK 28.2.13676358 (or $ANDROID_HOME/ndk/28.2.13676358)
#   cargo, cargo-ndk, rustup component add rust-src, rustup target add wasm32-unknown-unknown
#   java/javac (JDK 17+), python3, zip tools are not needed (python3 writes the archive)
#
# Usage:
#   packaging/android/build-apk.sh                     # dev APK, release profile
#   packaging/android/build-apk.sh --fast              # dev APK, fast profile
#   packaging/android/build-apk.sh --release \
#       --version-code 2 --version-name 0.1.4          # signed release APK
#   packaging/android/build-apk.sh --release --unsigned \
#       --version-code 2 --version-name 0.1.4          # unsigned, aligned release APK
#   packaging/android/build-apk.sh --library path/to/libarmorizon.so --output-dir /tmp/out
#
# Signed release builds need ARMORIZON_RELEASE_KEYSTORE, ARMORIZON_RELEASE_KEY_ALIAS,
# ARMORIZON_RELEASE_STORE_PASS and ARMORIZON_RELEASE_KEY_PASS. With --unsigned the build
# writes armorizon-release-arm64-v8a-unsigned.apk and stops before signing; sign it later with
# build-tools/lib/apksigner.jar. No Microsoft client ID is shipped: set HORIZON_MSA_CLIENT_ID
# yourself if you have your own Azure registration.

set -euo pipefail

profile=release
library_path=
output_dir=
release=0
unsigned=0
version_code=
version_name=

die() { printf 'error: %s\n' "$*" >&2; exit 1; }
warn() { printf 'warning: %s\n' "$*" >&2; }

while (($#)); do
    case $1 in
        --profile) profile=${2:?--profile needs a value}; shift 2 ;;
        --release) release=1; shift ;;
        --unsigned) unsigned=1; shift ;;
        --fast) profile=fast; shift ;;
        --library) library_path=${2:?--library needs a value}; shift 2 ;;
        --output-dir) output_dir=${2:?--output-dir needs a value}; shift 2 ;;
        --version-code) version_code=${2:?--version-code needs a value}; shift 2 ;;
        --version-name) version_name=${2:?--version-name needs a value}; shift 2 ;;
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        *) die "unknown argument: $1" ;;
    esac
done

case $profile in
    release|fast) ;;
    *) die "--profile must be release or fast" ;;
esac

if ((unsigned && !release)); then
    die '--unsigned requires --release.'
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
here=$root/packaging/android
cargo_output=${CARGO_TARGET_DIR:-$root/target}
case $cargo_output in
    /*) ;;
    *) cargo_output=$root/$cargo_output ;;
esac

if ((release)); then
    [[ ${version_code:-} =~ ^[1-9][0-9]*$ ]] || die 'release builds need --version-code (a positive integer).'
    [[ -n ${version_name:-} ]] || die 'release builds need --version-name.'
    launcher_toml=$root/crates/meridian-launcher/Cargo.toml
    crate_version=$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$launcher_toml" | head -n1)
    [[ $version_name == "$crate_version" ]] || die "--version-name $version_name does not match the launcher version $crate_version; bump crates/meridian-launcher/Cargo.toml first."
    if ((!unsigned)); then
        for name in ARMORIZON_RELEASE_KEYSTORE ARMORIZON_RELEASE_KEY_ALIAS \
            ARMORIZON_RELEASE_STORE_PASS ARMORIZON_RELEASE_KEY_PASS; do
            [[ -n ${!name:-} ]] || die "set $name before building a release APK."
        done
        [[ -f $ARMORIZON_RELEASE_KEYSTORE ]] || die 'ARMORIZON_RELEASE_KEYSTORE must point to an existing keystore file.'
    fi
elif [[ -n ${version_code:-} || -n ${version_name:-} ]]; then
    die '--version-code and --version-name require --release.'
fi

[[ -n ${ANDROID_HOME:-} ]] || die 'set ANDROID_HOME to the Android SDK directory.'
tools=$ANDROID_HOME/build-tools/36.0.0
platform=$ANDROID_HOME/platforms/android-36/android.jar
ndk=${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}
case $(uname -s) in
    Linux) host=linux-x86_64 ;;
    Darwin) host=darwin-x86_64 ;;
    *) die "unsupported host $(uname -s); use Build-Apk.ps1 on Windows." ;;
esac
toolchain=$ndk/toolchains/llvm/prebuilt/$host
readelf=$toolchain/bin/llvm-readelf
strip=$toolchain/bin/llvm-strip
clang=$toolchain/bin/aarch64-linux-android26-clang
cxx=$toolchain/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so
aapt2=$tools/aapt2
zipalign=$tools/zipalign
apksigner=$tools/apksigner
for required in "$aapt2" "$zipalign" "$tools/lib/apksigner.jar" "$tools/lib/d8.jar" "$readelf" "$strip" "$clang" "$cxx" "$platform"; do
    [[ -f $required ]] || die "Android SDK file is missing: $required"
done
command -v javac >/dev/null || die 'javac is not on PATH.'
command -v python3 >/dev/null || die 'python3 is not on PATH.'
command -v cargo >/dev/null || die 'cargo is not on PATH.'
command -v cargo-ndk >/dev/null || die 'cargo-ndk is not installed (cargo install cargo-ndk).'

if [[ -n $library_path && -z $output_dir ]]; then
    die 'pass --output-dir with --library to keep fixture APKs separate from the normal output.'
fi

if [[ -z $library_path ]]; then
    [[ -f $root/crates/meridian-android/Cargo.toml ]] || die 'the meridian-android crate is missing.'
    export ANDROID_NDK_HOME=$ndk
    # Dev builds leave ARMORIZON_RELEASE unset, so offline and Ely.by accounts work.
    unset ARMORIZON_RELEASE
    if ((release)); then export ARMORIZON_RELEASE=1; fi

    # The game's wasm std member and built-in mods are carried in libarmorizon.so
    # (crates/meridian-android/build.rs). Rebuild them with every APK so they match this tree.
    cargo build --locked -p cargo-horizon-mod --target-dir "$cargo_output"
    horizon_mod_tool=$cargo_output/debug/cargo-horizon-mod
    wasm_std=$cargo_output/horizon-wasm-std.wasm
    "$horizon_mod_tool" wasm-std "$wasm_std"
    export ARMORIZON_WASM_STD=$wasm_std

    build_mod() { # dir, manifest backup, output name, env var
        local dir=$1 backup=$2 name=$3 var=$4
        cp "$dir/horizon-mod.toml" "$backup"
        ( cd "$dir" && "$horizon_mod_tool" build --wasm )
        cp "$dir/target/horizon-mod/$name" "$cargo_output/$name"
        rm -f "$dir/mod.wasm"
        cp "$backup" "$dir/horizon-mod.toml"
        rm -f "$backup"
        printf -v "$var" '%s' "$cargo_output/$name"
        export "$var"
    }
    build_mod "$root/mods/logical-zoom" "$cargo_output/logical-zoom.toml.bak" logical_zoom.hmod ARMORIZON_BUILTIN_LOGICAL_ZOOM
    build_mod "$root/mods/bedrock-hud" "$cargo_output/bedrock-hud.toml.bak" meridian_bedrock_hud.hmod ARMORIZON_BUILTIN_BEDROCK_HUD

    exporters_zip=$cargo_output/exporters.zip
    rm -f "$exporters_zip"
    if cargo build --locked -p horizon-prepare --target-dir "$cargo_output" \
        && exporters_dir=$("$cargo_output/debug/horizon-prepare" compile-exporters --root "$root" | tail -n1) \
        && [[ -f $exporters_dir/manifest.json ]]; then
        python3 - "$exporters_dir" "$exporters_zip" <<'PY'
import json, os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with open(os.path.join(src, "manifest.json"), encoding="utf-8") as f:
    classes = json.load(f).get("classes") or {}
if not classes:
    raise SystemExit("empty exporter bundle at " + src)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.write(os.path.join(src, "manifest.json"), "manifest.json")
    for name in classes:
        if ".." in name or "\\" in name or not name.endswith(".class") or not (
            name.startswith("server/dev/horizonlab/parity/") or name.startswith("client/dev/horizonlab/parity/")
        ):
            raise SystemExit("non-Horizon class in exporter bundle: " + name)
        z.write(os.path.join(src, name), name)
PY
        export ARMORIZON_EXPORTERS_ZIP=$exporters_zip
    else
        rm -f "$exporters_zip"
        if ((release)); then die 'precompiled exporters failed to build.'; fi
        warn 'precompiled exporters skipped.'
    fi

    # Scoped to the Android game, not host tools or wasm. Cargo fingerprints flags.
    # Avoid silently discarding caller-supplied rustflags.
    [[ -z ${RUSTFLAGS:-} && -z ${CARGO_ENCODED_RUSTFLAGS:-} ]] \
        || die 'unset RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS for the Android emutls build.'
    [[ -f $(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.toml ]] \
        || die 'install rust-src for the active toolchain (rustup component add rust-src).'
    shopt -s nullglob
    builtins=("$toolchain"/lib/clang/*/lib/linux/libclang_rt.builtins-aarch64-android.a)
    shopt -u nullglob
    ((${#builtins[@]} == 1)) \
        || die "expected exactly one Android aarch64 clang builtins archive under $toolchain/lib/clang; found ${#builtins[@]}."
    # Unit separator preserves an SDK path containing spaces.
    flags=$(printf '%s\x1f' '-Zthreads=8' '-Zhas-thread-local=yes' '-Ztls-model=emulated' '-C' "link-arg=${builtins[0]}")
    flags=${flags%$'\x1f'}
    RUSTC_BOOTSTRAP=1 CARGO_ENCODED_RUSTFLAGS="$flags" \
        cargo ndk -t arm64-v8a -P 26 build -Zbuild-std=std,panic_abort \
            --locked -p meridian-android --profile "$profile" --target-dir "$cargo_output"
    library_path=$cargo_output/aarch64-linux-android/$profile/libarmorizon.so
fi

[[ -f $library_path ]] || die "library not found: $library_path"
library=$(cd "$(dirname "$library_path")" && pwd)/$(basename "$library_path")

header=$("$readelf" -h "$library")
grep -qE 'Machine:[[:space:]]+AArch64' <<<"$header" || die "expected an AArch64 shared library: $library"
grep -qE 'Type:[[:space:]]+DYN' <<<"$header" || die "expected a shared object: $library"
mapfile -t segments < <("$readelf" -lW "$library" | grep -E '^[[:space:]]*LOAD')
((${#segments[@]})) || die "no LOAD segments: $library"
for segment in "${segments[@]}"; do
    align=${segment##* }
    align=${align#0x}
    [[ $align =~ ^[0-9a-fA-F]+$ ]] || die "cannot read LOAD alignment: $segment"
    ((16#$align >= 16384)) || die "LOAD segments must be aligned for 16 KB pages: $segment"
done
"$readelf" --dyn-syms --wide "$library" | grep -qE '[[:space:]]GLOBAL[[:space:]]+DEFAULT[[:space:]]+[0-9]+[[:space:]]+ANativeActivity_onCreate$' \
    || die 'the library does not export ANativeActivity_onCreate.'

[[ -n $output_dir ]] || output_dir=$cargo_output/android
mkdir -p "$output_dir"
out=$(cd "$output_dir" && pwd)
if ((unsigned)); then apk_name=armorizon-release-arm64-v8a-unsigned.apk
elif ((release)); then apk_name=armorizon-release-arm64-v8a.apk
else apk_name=armorizon-dev-arm64-v8a.apk; fi
apk=$out/$apk_name

if ((unsigned)); then
    signing=()
elif ((release)); then
    signing=(--ks "$ARMORIZON_RELEASE_KEYSTORE" --ks-key-alias "$ARMORIZON_RELEASE_KEY_ALIAS"
        --ks-pass env:ARMORIZON_RELEASE_STORE_PASS --key-pass env:ARMORIZON_RELEASE_KEY_PASS)
else
    debug_key=$HOME/.android/armorizon-debug.keystore
    if [[ ! -f $debug_key ]]; then
        mkdir -p "$(dirname "$debug_key")"
        keytool -genkeypair -storetype PKCS12 -keystore "$debug_key" -storepass android -keypass android \
            -alias armorizon-debug -keyalg RSA -keysize 2048 -validity 10000 -dname 'CN=Armorizon Debug'
    fi
    signing=(--ks "$debug_key" --ks-key-alias armorizon-debug --ks-pass pass:android --key-pass pass:android)
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/armorizon-apk-XXXXXX")
trap 'rm -rf "$work"' EXIT
unsigned_apk=$work/unsigned.apk
aligned=$work/aligned.apk
signed=$work/signed.apk
java_lib=$work/libarmorizon_java.so
classes=$work/classes

if ((release)); then
    # Symbol tables (~46 MB) only name functions in crash reports, and Android keeps the library
    # twice (in the APK and extracted): ship it stripped and keep a named copy for crash reports.
    symbols=$out/symbols
    mkdir -p "$symbols"
    named=$symbols/libarmorizon-$version_name.so
    cp "$library" "$named"
    library=$work/libarmorizon.so
    "$strip" --strip-all -o "$library" "$named"
fi

"$clang" "$here/Java-Launcher.c" -ldl -o "$java_lib"

mapfile -t sources < <(find "$here/java" -name '*.java')
javac --release 8 -nowarn -Xlint:-options -classpath "$platform" -d "$classes" "${sources[@]}"
mapfile -t compiled < <(find "$classes" -name '*.class')
java -cp "$tools/lib/d8.jar" com.android.tools.r8.D8 --release --min-api 26 --lib "$platform" --output "$work" "${compiled[@]}"

manifest=$here/AndroidManifest.xml
if ((release)); then
    manifest=$work/AndroidManifest.xml
    sed -e 's/package="io\.github\.zoofcmd\.armorizon\.dev"/package="io.github.zoofcmd.armorizon"/' \
        -e "s/android:versionCode=\"1\"/android:versionCode=\"$version_code\"/" \
        -e "s/android:versionName=\"0\.1\.0-dev\"/android:versionName=\"$version_name\"/" \
        -e 's/android:label="Armorizon Dev"/android:label="Armorizon"/' \
        -e 's/android:debuggable="true"/android:debuggable="false"/' \
        -e 's/io\.github\.zoofcmd\.armorizon\.dev\.diagnostics/io.github.zoofcmd.armorizon.diagnostics/' \
        "$here/AndroidManifest.xml" >"$manifest"
    if grep -q '\.dev\b' "$manifest"; then die 'the release manifest still names the .dev package.'; fi
    if grep -q 'debuggable="true"' "$manifest"; then die 'the release manifest is still debuggable.'; fi
fi

resources=$work/res.zip
"$aapt2" compile --dir "$here/res" -o "$resources"
"$aapt2" link -o "$unsigned_apk" --manifest "$manifest" -I "$platform" "$resources"

python3 - "$unsigned_apk" "$library" "$work/classes.dex" "$java_lib" "$cxx" <<'PY'
import sys, zipfile
apk, *files = sys.argv[1:]
with zipfile.ZipFile(apk, "a") as z:
    for path in files:
        name = path.rsplit("/", 1)[-1]
        if name.endswith(".dex"):
            z.write(path, name, compress_type=zipfile.ZIP_DEFLATED)
        else:
            z.write(path, "lib/arm64-v8a/" + name, compress_type=zipfile.ZIP_STORED)
PY

"$zipalign" -P 16 -f 4 "$unsigned_apk" "$aligned"
if ((unsigned)); then
    "$zipalign" -c -P 16 4 "$aligned"
    mv "$aligned" "$apk"
    printf '%s\n' "$apk"
    exit 0
fi
java -jar "$tools/lib/apksigner.jar" sign "${signing[@]}" --v4-signing-enabled false --out "$signed" "$aligned"
java -jar "$tools/lib/apksigner.jar" verify "$signed"
"$zipalign" -c -P 16 4 "$signed"
mv -f "$signed" "$apk"
printf '%s\n' "$apk"
