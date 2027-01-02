#!/usr/bin/env bash
# Install or check Termux prerequisites for building and testing Graft.
#
# Usage:
#   ./scripts/setup-termux.sh
#   ./scripts/setup-termux.sh --check
#   ./scripts/setup-termux.sh --with-diagnostics
#   ./scripts/setup-termux.sh --help
#
# Default mode installs missing packages. It does not run `pkg upgrade -y`.
# `--check` installs nothing and exits nonzero when a required check fails.

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
MIN_RUST="1.87"
MIN_PROOT="5.1.107.104"
CHECK_ONLY=0
WITH_DIAGNOSTICS=0
PROBLEMS=0
WARNINGS=0

usage() {
    cat <<'EOF'
Usage: ./scripts/setup-termux.sh [--check] [--with-diagnostics]

  (no flags)            Install missing Termux packages, fetch locked crates,
                        then run the same checks as --check.
  --check               Report every problem with its fix. Install nothing.
  --with-diagnostics    Also install optional tools: strace and getconf.
  --help                Show this help.

The default install does not run `pkg upgrade -y`.
EOF
}

die() {
    echo "setup-termux: $*" >&2
    exit 1
}

warn() {
    echo "warning: $*" >&2
    WARNINGS=$((WARNINGS + 1))
}

problem() {
    echo "$*" >&2
    PROBLEMS=$((PROBLEMS + 1))
}

version_ge() {
    local have=$1 need=$2
    [ "$(printf '%s\n%s\n' "$need" "$have" | sort -V | head -n 1)" = "$need" ]
}

is_termux() {
    [ -n "${TERMUX_VERSION:-}" ] || [ -n "${PREFIX:-}" ]
}

in_private_storage() {
    local path=$1
    case "$path" in
        /data/data/com.termux/files | /data/data/com.termux/files/*) return 0 ;;
        /data/user/*/com.termux/files | /data/user/*/com.termux/files/*) return 0 ;;
        *) return 1 ;;
    esac
}

usable_exec() {
    local path=$1
    [ -f "$path" ] && [ -x "$path" ]
}

find_on_path() {
    local name=$1
    local path=${PATH-}
    local dir
    # Walk PATH without globbing. Relative entries are ignored, matching Graft.
    while [ -n "$path" ]; do
        dir=${path%%:*}
        if [ "$dir" = "$path" ]; then
            path=
        else
            path=${path#*:}
        fi
        case "$dir" in
            /*)
                if usable_exec "$dir/$name"; then
                    echo "$dir/$name"
                    return 0
                fi
                ;;
        esac
    done
    return 1
}

locate_proot() {
    if [ -n "${PREFIX:-}" ]; then
        case "$PREFIX" in
            /*)
                if usable_exec "$PREFIX/bin/proot"; then
                    echo "$PREFIX/bin/proot"
                    return 0
                fi
                ;;
        esac
    fi
    find_on_path proot
}

rustc_version() {
    rustc --version 2>/dev/null | awk '{print $2}'
}

rustc_host() {
    rustc -vV 2>/dev/null | awk '/^host:/ {print $2}'
}

valid_ipv4() {
    local ip=$1 o
    [[ "$ip" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]] || return 1
    IFS=. read -r -a octets <<<"$ip"
    for o in "${octets[@]}"; do
        [ "$o" -le 255 ] || return 1
        # Reject leading zeros other than a lone 0, matching a strict parse.
        if [ "${#o}" -gt 1 ] && [ "${o#0}" != "$o" ]; then
            return 1
        fi
    done
    return 0
}

valid_ipv6() {
    local ip=$1
    # Conservative IPv6 check: hex groups and colons, optional IPv4 tail.
    [[ "$ip" == *:* ]] || return 1
    [[ "$ip" =~ ^[0-9A-Fa-f:.]+$ ]] || return 1
    [[ "$ip" != *:::* ]] || return 1
    return 0
}

valid_ip() {
    valid_ipv4 "$1" || valid_ipv6 "$1"
}

check_dns_fallback() {
    # Unset is fine. An empty or malformed value fails every container preparation.
    if [ -z "${GRAFT_DNS_FALLBACK+x}" ]; then
        return 0
    fi
    local raw=$GRAFT_DNS_FALLBACK
    local part trimmed rest
    rest=$raw
    while true; do
        part=${rest%%,*}
        if [ "$part" = "$rest" ]; then
            rest=
        else
            rest=${rest#*,}
        fi
        trimmed=${part#"${part%%[![:space:]]*}"}
        trimmed=${trimmed%"${trimmed##*[![:space:]]}"}
        if [ -z "$trimmed" ] || ! valid_ip "$trimmed"; then
            problem "GRAFT_DNS_FALLBACK has an invalid IP address \`${trimmed}\`: unset it or set comma-separated IP addresses"
            return 0
        fi
        [ -n "$rest" ] || break
    done
}

pkg_install() {
    if ! command -v pkg >/dev/null 2>&1; then
        die "pkg is missing; this script must run in Termux"
    fi
    pkg install -y "$@"
}

need_pkg_update=0

install_missing() {
    local rust_ok=0
    if command -v rustc >/dev/null 2>&1 && command -v cargo >/dev/null 2>&1; then
        local ver
        ver=$(rustc_version)
        if [ -n "$ver" ] && version_ge "$ver" "$MIN_RUST"; then
            rust_ok=1
        fi
    fi

    local proot_ok=0
    if locate_proot >/dev/null; then
        proot_ok=1
    fi

    local extra=()
    if [ "$WITH_DIAGNOSTICS" -eq 1 ]; then
        command -v strace >/dev/null 2>&1 || extra+=(strace)
        command -v getconf >/dev/null 2>&1 || extra+=(getconf)
    fi

    if [ "$rust_ok" -eq 0 ] || [ "$proot_ok" -eq 0 ] || [ "${#extra[@]}" -gt 0 ]; then
        need_pkg_update=1
    fi

    if [ "$need_pkg_update" -eq 1 ]; then
        pkg update
    fi

    if [ "$rust_ok" -eq 0 ]; then
        echo "installing rust (need rustc $MIN_RUST or newer)"
        pkg_install rust
    fi
    if [ "$proot_ok" -eq 0 ]; then
        echo "installing proot"
        pkg_install proot
    fi
    if [ "${#extra[@]}" -gt 0 ]; then
        echo "installing diagnostic tools: ${extra[*]}"
        pkg_install "${extra[@]}"
    fi

    if ! command -v cargo >/dev/null 2>&1; then
        die "cargo is still missing after pkg install rust"
    fi
    echo "fetching locked crates"
    (cd "$ROOT" && cargo fetch --locked)
}

run_checks() {
    local checkout
    checkout=$(readlink -f "$ROOT")

    if ! is_termux; then
        problem "not running in Termux: open F-Droid or GitHub Termux and rerun this script"
    fi

    local machine arch
    machine=$(uname -m)
    if [ "$machine" != "aarch64" ]; then
        problem "uname -m is $machine: use an aarch64 phone"
    fi
    if command -v dpkg >/dev/null 2>&1; then
        arch=$(dpkg --print-architecture 2>/dev/null || true)
        if [ -n "$arch" ] && [ "$arch" != "aarch64" ]; then
            problem "dpkg --print-architecture is $arch: reinstall Termux with an aarch64 bootstrap"
        fi
    fi

    local apk_release=${TERMUX_APP__APK_RELEASE:-${TERMUX_APK_RELEASE:-}}
    case "$apk_release" in
        "Google Play Store" | "Play Store" | "Play")
            warn "this Termux build reports '$apk_release'; Graft v1 supports F-Droid or GitHub Termux"
            ;;
    esac

    if ! in_private_storage "$checkout"; then
        problem "checkout is outside Termux private storage ($checkout): clone into \$HOME"
    fi

    if command -v df >/dev/null 2>&1; then
        local avail_kb
        avail_kb=$(df -Pk "$ROOT" | awk 'NR==2 {print $4}')
        if [ -n "${avail_kb:-}" ] && [ "$avail_kb" -lt 2621440 ]; then
            warn "free space is below about 2.5 GB; rust and a debug build need room"
        fi
    fi

    if [ -z "${PREFIX:-}" ]; then
        problem "PREFIX is unset: run \`export PREFIX=/data/data/com.termux/files/usr\`"
    fi

    if ! command -v rustc >/dev/null 2>&1; then
        problem "missing rustc: run \`pkg install rust\`"
    else
        local ver host rustc_path
        ver=$(rustc_version)
        if [ -z "$ver" ] || ! version_ge "$ver" "$MIN_RUST"; then
            problem "rustc ${ver:-unknown} is too old: run \`pkg install rust\`"
        fi
        host=$(rustc_host)
        if [ -n "${PREFIX:-}" ] && [ "$host" != "aarch64-linux-android" ]; then
            problem "rustc host is ${host:-unknown}: run \`pkg install rust\` so the Termux compiler is used"
        fi
        rustc_path=$(command -v rustc)
        if [ -n "${PREFIX:-}" ]; then
            case "$rustc_path" in
                "$PREFIX"/bin/rustc) ;;
                *)
                    problem "rustc is $rustc_path: remove rustup shims from PATH so Termux rustc is first"
                    ;;
            esac
        fi
    fi

    if ! command -v cargo >/dev/null 2>&1; then
        problem "missing cargo: run \`pkg install rust\`"
    elif [ -n "${PREFIX:-}" ]; then
        local cargo_path
        cargo_path=$(command -v cargo)
        case "$cargo_path" in
            "$PREFIX"/bin/cargo) ;;
            *)
                problem "cargo is $cargo_path: remove rustup shims from PATH so Termux cargo is first"
                ;;
        esac
    fi

    if ! command -v cc >/dev/null 2>&1; then
        problem "missing C compiler: run \`pkg install rust\`"
    fi

    if ! locate_proot >/dev/null; then
        problem "missing proot: run \`pkg install proot\`"
    elif command -v dpkg-query >/dev/null 2>&1; then
        local proot_ver
        proot_ver=$(dpkg-query -W -f='${Version}' proot 2>/dev/null || true)
        if [ -n "$proot_ver" ] && ! dpkg --compare-versions "$proot_ver" ge "$MIN_PROOT"; then
            warn "proot $proot_ver is older than $MIN_PROOT: run \`pkg install proot\`"
        fi
    fi

    if ! command -v sh >/dev/null 2>&1 && ! find_on_path sh >/dev/null; then
        problem "missing sh: run \`pkg install dash\`"
    fi
    if ! command -v sleep >/dev/null 2>&1 && ! find_on_path sleep >/dev/null; then
        problem "missing sleep: run \`pkg install coreutils\`"
    fi

    local tmp=${TMPDIR:-}
    if [ -z "$tmp" ]; then
        problem "TMPDIR is unset: run \`export TMPDIR=\"\$PREFIX/tmp\"\`"
    else
        case "$tmp" in
            /*) ;;
            *) problem "TMPDIR is not absolute: run \`export TMPDIR=\"\$PREFIX/tmp\"\`" ;;
        esac
        case "$tmp" in
            *:*) problem "TMPDIR contains ':': run \`export TMPDIR=\"\$PREFIX/tmp\"\`" ;;
        esac
        if [ ! -d "$tmp" ] || [ ! -w "$tmp" ]; then
            problem "TMPDIR is not writable: run \`export TMPDIR=\"\$PREFIX/tmp\"\`"
        elif [ ! -x "$tmp" ]; then
            problem "TMPDIR is not executable: run \`export TMPDIR=\"\$PREFIX/tmp\"\`"
        fi
    fi

    case "${GRAFT_PROOT_NO_SECCOMP-}" in
        "" | 0 | 1) ;;
        *)
            problem "GRAFT_PROOT_NO_SECCOMP must be 0, 1, or empty: unset it or set GRAFT_PROOT_NO_SECCOMP=1"
            ;;
    esac

    check_dns_fallback

    if [ "$WITH_DIAGNOSTICS" -eq 1 ] || [ "$CHECK_ONLY" -eq 1 ]; then
        if [ "$WITH_DIAGNOSTICS" -eq 1 ]; then
            command -v strace >/dev/null 2>&1 || problem "missing strace: run \`pkg install strace\`"
            command -v getconf >/dev/null 2>&1 || problem "missing getconf: run \`pkg install getconf\`"
        fi
    fi
}

while [ $# -gt 0 ]; do
    case "$1" in
        --check) CHECK_ONLY=1 ;;
        --with-diagnostics) WITH_DIAGNOSTICS=1 ;;
        --help | -h)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "unknown argument: $1"
            ;;
    esac
    shift
done

if [ "$CHECK_ONLY" -eq 0 ]; then
    if ! is_termux; then
        die "this script is for Termux; on a Linux host use rustup and a C compiler"
    fi
    machine=$(uname -m)
    [ "$machine" = "aarch64" ] || die "uname -m is $machine: use an aarch64 phone"
    checkout=$(readlink -f "$ROOT")
    in_private_storage "$checkout" || die "checkout is outside Termux private storage ($checkout): clone into \$HOME"
    install_missing
fi

run_checks

if [ "$PROBLEMS" -gt 0 ]; then
    echo "setup-termux: $PROBLEMS problem(s) found" >&2
    exit 1
fi

if [ "$CHECK_ONLY" -eq 1 ]; then
    echo "setup-termux: checks passed"
else
    echo "setup-termux: packages are ready"
fi
if [ "$WARNINGS" -gt 0 ]; then
    echo "setup-termux: $WARNINGS warning(s)" >&2
fi
exit 0
