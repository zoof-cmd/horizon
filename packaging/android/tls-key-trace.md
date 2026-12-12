# Diagnostic pthread-key trace (opt-in only)

The qa619 logs say Rust aborted in `:game` with "out of TLS keys". The named
Server thread / Post effects thread encountered failure; they do not identify
the creator of the exhausted keys. These processes had different PIDs.

This is a **link-time diagnostic**, not a fix or a release configuration.
It logs every intercepted create/delete to stderr as one `tls-key` line,
including the returned error code, key on success, return PC and cumulative
successful creates/deletes and failures. Failure's `key=0x0` is a placeholder,
not an output key. Sequence numbers and counter snapshots can appear out of
order with concurrent calls; counts are not a process-wide live-key count.
No pthread key, `thread_local`, heap allocation, symbol lookup or logging API
is used by the tracer. It preserves errno around its write, but tracing changes
timing, and writes can fail, block or be lost. Avoid collecting sensitive logs
on a shared device.

## Build the native library only

Use the same SDK/NDK, inputs, Cargo features and profile as the build being
investigated. Prepare the wasm/mod/exporter inputs as in `build-apk.sh` without
running its packaging stage. In a separate diagnostic target directory, e.g.:

```sh
root="$PWD"
ndk="$ANDROID_NDK_HOME"
cc="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"
out="$root/target/tls-key-diagnostic"
mkdir -p "$out"
"$cc" -std=c11 -O2 -g -fPIC -c packaging/android/tls-key-trace.c -o "$out/tls-key-trace.o"
# ARMORIZON_WASM_STD, ARMORIZON_BUILTIN_LOGICAL_ZOOM,
# ARMORIZON_BUILTIN_BEDROCK_HUD and ARMORIZON_EXPORTERS_ZIP must point to
# the prepared matching inputs; set ARMORIZON_RELEASE as for the comparison.
export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
export CARGO_PROFILE_RELEASE_STRIP=none
export RUSTFLAGS="-C link-arg=$out/tls-key-trace.o -C link-arg=-Wl,--wrap=pthread_key_create -C link-arg=-Wl,--wrap=pthread_key_delete -C link-arg=-Wl,--build-id=sha1"
cargo ndk -t arm64-v8a -P 26 build --locked -p meridian-android --profile release --target-dir "$out"
```

`RUSTFLAGS` replaces the repository's configured flags: use this only in an
isolated shell. Do not reuse this target directory or environment for release.
Save the **unstripped** `aarch64-linux-android/release/libarmorizon.so`, its
SHA-256, `llvm-readelf -n` build ID, git revision, dirty diff, Rust/NDK versions,
and all flags alongside the trace. `build-apk.sh` strips the packaged copy;
never overwrite the unstripped file. Verify wrapper references in the final
link/map or disassembly, and verify diagnostic lines on-device before relying
on absence of events. This recipe has not been verified with Android NDK here.

Capture complete logcat from process start, including `tls-key` lines and the
crash, and capture `/proc/<game-pid>/maps` while the same process is alive.
Match mappings to the exact library and its build ID, then subtract ELF load
bias from each PC (use segment file offsets from `llvm-readelf -lW`, not merely
the first executable mapping address); resolve the resulting ELF virtual
address with NDK `llvm-symbolizer --obj=<unstripped-so> <address>`. A return PC
may point just after the call; subtract one byte for source-line lookup if
needed. Group successful creates by caller and match deletes by key and time;
keys can be recycled, and concurrent event order can be ambiguous.

## Coverage and limitations

`--wrap` redirects references resolved in the final link of `libarmorizon.so`,
including statically linked Rust/native objects where the linker sees those
references. It does **not** interpose calls inside already linked shared
libraries (Android runtime, drivers, libc++, other DSOs), dynamically resolved
symbols, or internal/hidden libc calls. Rust std calls may or may not be
intercepted depending on linking and optimization: verify rather than assume.
Existing keys before tracing and allocations in uninstrumented DSOs are
invisible; a rising traced balance is evidence only for the observed subset.
If the failure is visible but the observed balance is small, that is not proof
that keys do not leak elsewhere. A missing failure line may itself be outside
coverage or lost to logging. Full process-wide attribution needs a separate,
platform-compatible instrumentation strategy and validation.
