#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
build="${1:-target/release}"
archive="${2:-target/vasilka-linux-x86_64.tar.gz}"
if [ -e "$archive" ]; then
    printf '%s\n' "Archive already exists: $archive" >&2
    exit 1
fi
parent="$(dirname "$archive")"
mkdir -p "$parent"
package="$(mktemp -d "$parent/vasilka-package-XXXXXXXX")"
cp "$build/vasilka-desktop" "$build/vasilka" "$build/sample-atlas" README.md crates/vasilka-desktop/assets/OFL-LiberationSans.txt "$package/"
printf '%s\n' '[Vasilka]' > "$package/portable.ini"
if [ -n "${VASILKA_PACKAGE_FFMPEG_DIR:-}" ] || [ -n "${VASILKA_PACKAGE_ONNX_RUNTIME:-}" ]; then
    mkdir "$package/runtime"
    if [ -n "${VASILKA_PACKAGE_FFMPEG_DIR:-}" ]; then
        cp "$VASILKA_PACKAGE_FFMPEG_DIR/ffmpeg" "$VASILKA_PACKAGE_FFMPEG_DIR/ffprobe" "$package/runtime/"
    fi
    if [ -n "${VASILKA_PACKAGE_ONNX_RUNTIME:-}" ]; then
        cp "$VASILKA_PACKAGE_ONNX_RUNTIME" "$package/runtime/libonnxruntime.so"
    fi
fi
cat > "$package/Vasilka" <<'LAUNCHER'
#!/bin/sh
set -eu
root="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
export VASILKA_RUST_HOME="${VASILKA_RUST_HOME:-$root/data}"
if [ -x "$root/runtime/ffmpeg" ]; then export VASILKA_FFMPEG="${VASILKA_FFMPEG:-$root/runtime/ffmpeg}"; fi
if [ -x "$root/runtime/ffprobe" ]; then export VASILKA_FFPROBE="${VASILKA_FFPROBE:-$root/runtime/ffprobe}"; fi
if [ -f "$root/runtime/libonnxruntime.so" ]; then export ORT_DYLIB_PATH="${ORT_DYLIB_PATH:-$root/runtime/libonnxruntime.so}"; fi
exec "$root/vasilka-desktop" "$@"
LAUNCHER
chmod +x "$package/Vasilka"
tar -C "$package" -czf "$archive" .
printf '%s\n' "$archive"
