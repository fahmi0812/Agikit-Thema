#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CLI_BIN="$REPO_ROOT/target/release/agy-theme"
DAEMON_BIN="$REPO_ROOT/target/release/agy-theme-daemon"

if [ -n "${HOME:-}" ] && [ -d "${HOME}/.cargo/bin" ]; then
    case ":${PATH}:" in
        *":${HOME}/.cargo/bin:"*) ;;
        *) export PATH="${HOME}/.cargo/bin:${PATH}" ;;
    esac
fi

RELEASE_BASE_URL="${AGY_RELEASE_BASE_URL:-https://github.com/fahmi0812/Agikit-Thema/releases/latest/download}"
RELEASE_BASE_URL="${RELEASE_BASE_URL%/}"

FROM_SOURCE=0
if [ "${AGY_BUILD_FROM_SOURCE:-0}" = "1" ]; then
    FROM_SOURCE=1
fi
FORCE_UPDATE=0
ENSURE_BINARIES_ONLY=0
ARGS=()

while [ "$#" -gt 0 ]; do
    arg="$1"
    shift
    case "$arg" in
        --from-source)
            FROM_SOURCE=1
            ;;
        --update)
            FORCE_UPDATE=1
            ;;
        --ensure-binaries-only)
            ENSURE_BINARIES_ONLY=1
            ;;
        *)
            ARGS+=("$arg")
            ;;
    esac
done

download_file() {
    local url="$1"
    local dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$dest"
        return $?
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" "$url"
        return $?
    fi
    return 1
}

compute_sha256() {
    local file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print tolower($1)}'
        return 0
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print tolower($1)}'
        return 0
    fi
    return 1
}

lookup_checksum() {
    local manifest="$1"
    local asset="$2"
    local line hash rest
    while IFS= read -r line || [ -n "$line" ]; do
        line="${line%$'\r'}"
        case "$line" in
            ""|\#*) continue ;;
        esac
        hash="${line%%[[:space:]]*}"
        rest="${line#"$hash"}"
        rest="${rest#"${rest%%[![:space:]]*}"}"
        rest="${rest%"${rest##*[![:space:]]}"}"
        rest="${rest#\*}"
        if [ "$rest" = "$asset" ]; then
            if [[ "$hash" =~ ^[0-9a-f]{64}$ ]]; then
                printf '%s\n' "$hash"
                return 0
            fi
            return 1
        fi
    done < "$manifest"
    return 1
}

build_from_source() {
    if ! command -v cargo >/dev/null 2>&1; then
        cat >&2 <<'EOF'
[install-unix] Error: Prebuilt binaries unavailable and 'cargo' not found in PATH.
Install Rust toolchain first:
  - Universal (recommended): curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  - Pop!_OS / Ubuntu / Debian: sudo apt update && sudo apt install -y build-essential curl
  - Fedora: sudo dnf install -y gcc curl
  - Arch Linux: sudo pacman -S --needed base-devel curl
  - macOS: xcode-select --install
Then restart your shell (or run: source "$HOME/.cargo/env") and re-run this script.
EOF
        exit 1
    fi
    echo "[install-unix] Building Rust release binaries (cargo build --release)..."
    (cd "$REPO_ROOT" && cargo build --release)
}

ensure_binaries() {
    if [ "$FROM_SOURCE" -ne 1 ] && [ "$FORCE_UPDATE" -ne 1 ] && [ -x "$CLI_BIN" ] && [ -x "$DAEMON_BIN" ]; then
        return 0
    fi

    local os_name arch_name target_slug=""
    os_name="$(uname -s)"
    arch_name="$(uname -m)"
    case "${os_name}/${arch_name}" in
        Linux/x86_64)  target_slug="linux-x86_64" ;;
        Darwin/arm64)  target_slug="macos-arm64" ;;
        Darwin/x86_64) target_slug="macos-x86_64" ;;
        *)             target_slug="" ;;
    esac

    if [ "$FROM_SOURCE" -ne 1 ] && [ -n "$target_slug" ] && { command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1; }; then
        local cli_asset daemon_asset expected_cli expected_daemon actual_cli actual_daemon
        cli_asset="agy-theme-${target_slug}"
        daemon_asset="agy-theme-daemon-${target_slug}"
        TMP_DIR="$(mktemp -d)"
        trap 'rm -rf "${TMP_DIR:-}"' EXIT INT TERM

        echo "[install-unix] Checking prebuilt release binaries (${target_slug})..."
        if ! download_file "${RELEASE_BASE_URL}/SHA256SUMS.txt" "$TMP_DIR/SHA256SUMS.txt"; then
            echo "[install-unix] Prebuilt SHA256SUMS.txt unavailable; falling back to cargo build --release."
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            build_from_source
            return 0
        fi

        expected_cli="$(lookup_checksum "$TMP_DIR/SHA256SUMS.txt" "$cli_asset" || true)"
        if [ -z "$expected_cli" ]; then
            echo "[install-unix] SECURITY ERROR: missing checksum entry for ${cli_asset} in SHA256SUMS.txt." >&2
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            exit 1
        fi

        expected_daemon="$(lookup_checksum "$TMP_DIR/SHA256SUMS.txt" "$daemon_asset" || true)"
        if [ -z "$expected_daemon" ]; then
            echo "[install-unix] SECURITY ERROR: missing checksum entry for ${daemon_asset} in SHA256SUMS.txt." >&2
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            exit 1
        fi

        if ! download_file "${RELEASE_BASE_URL}/${cli_asset}" "$TMP_DIR/cli" \
            || ! download_file "${RELEASE_BASE_URL}/${daemon_asset}" "$TMP_DIR/daemon"; then
            echo "[install-unix] Prebuilt binary download failed; falling back to cargo build --release."
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            build_from_source
            return 0
        fi

        if ! actual_cli="$(compute_sha256 "$TMP_DIR/cli")" \
            || ! actual_daemon="$(compute_sha256 "$TMP_DIR/daemon")"; then
            echo "[install-unix] SECURITY ERROR: neither 'sha256sum' nor 'shasum' found; cannot verify downloaded binaries." >&2
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            exit 1
        fi

        if [ "$actual_cli" != "$expected_cli" ]; then
            echo "[install-unix] SECURITY ERROR: SHA256 mismatch for ${cli_asset} (expected ${expected_cli}, got ${actual_cli})." >&2
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            exit 1
        fi

        if [ "$actual_daemon" != "$expected_daemon" ]; then
            echo "[install-unix] SECURITY ERROR: SHA256 mismatch for ${daemon_asset} (expected ${expected_daemon}, got ${actual_daemon})." >&2
            rm -rf "$TMP_DIR"
            TMP_DIR=""
            trap - EXIT INT TERM
            exit 1
        fi

        mkdir -p "$REPO_ROOT/target/release"
        chmod +x "$TMP_DIR/cli" "$TMP_DIR/daemon"
        if [ "$os_name" = "Darwin" ]; then
            xattr -d com.apple.quarantine "$TMP_DIR/cli" "$TMP_DIR/daemon" 2>/dev/null || true
        fi
        mv -f "$TMP_DIR/cli" "$CLI_BIN"
        mv -f "$TMP_DIR/daemon" "$DAEMON_BIN"
        rm -rf "$TMP_DIR"
        TMP_DIR=""
        trap - EXIT INT TERM
        echo "[install-unix] Verified and installed prebuilt binaries (${target_slug})."
        return 0
    fi

    build_from_source
}

ensure_binaries

if [ "$ENSURE_BINARIES_ONLY" -eq 1 ]; then
    exit 0
fi

if [ "${#ARGS[@]}" -eq 0 ]; then
    exec "$CLI_BIN" --root "$REPO_ROOT" install
fi

case "${ARGS[0]}" in
    --no-startup|--watch-themes)
        exec "$CLI_BIN" --root "$REPO_ROOT" install "${ARGS[@]}"
        ;;
    --foreground|foreground|run)
        if [ "${#ARGS[@]}" -gt 1 ]; then
            exec "$CLI_BIN" --root "$REPO_ROOT" daemon "${ARGS[@]:1}"
        else
            exec "$CLI_BIN" --root "$REPO_ROOT" daemon
        fi
        ;;
    *)
        exec "$CLI_BIN" --root "$REPO_ROOT" "${ARGS[@]}"
        ;;
esac
