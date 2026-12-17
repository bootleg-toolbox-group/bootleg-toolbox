#!/usr/bin/env bash
# Mandatory checks before a commit: the union of CLAUDE.md and the CI (.github/workflows).
#
#   scripts/controls.sh
#
# Order (cheap first): clippy, typos, zizmor, cargo-deny, MSRV, tests, tests without AVX2,
# testdata snapshots, tests under Wine. Stops at the first failure; a summary check by
# check is always printed at the end.
#
# - Logs: target/controls/<date>/NN-name.log (and temporary files: target/controls/tmp,
#   never /tmp, which is RAM).
# - Network: only the refresh of cargo-deny (crate index + advisory database). Every other
#   step runs offline (CARGO_NET_OFFLINE, zizmor --offline). No sudo.
# - Writes nothing outside target/, except what the tools keep by themselves: the cargo
#   index and the advisory database (~/.cargo, deny step), the Wine prefix (~/.wine).
# - The toolchain is NOT updated here (that would be a network action): the CI uses the
#   latest stable, so run `rustup update stable` yourself before a publication.
#   The compiler in use is printed below.
# - zizmor and typos are skipped, with a clear notice, when not installed (nothing is
#   installed by this script).

set -u
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 2
ROOT=$PWD

STAMP=$(date +%Y%m%d-%H%M%S)
LOGDIR="$ROOT/target/controls/$STAMP"
mkdir -p "$LOGDIR" "$ROOT/target/controls/tmp" || { echo "Cannot create $LOGDIR" >&2; exit 2; }
export TMPDIR="$ROOT/target/controls/tmp"

# Names, results, durations: filled by run/skip, printed by summary.
NAMES=(); RESULTS=(); TIMES=(); NOTES=()
FAILED=""
N=0
TOTAL_START=$SECONDS

summary() {
    local i
    echo
    echo "================ Summary ================"
    for i in "${!NAMES[@]}"; do
        printf '%-9s %-34s %5ss  %s\n' "${RESULTS[$i]}" "${NAMES[$i]}" "${TIMES[$i]}" "${NOTES[$i]}"
    done
    echo "Total: $((SECONDS - TOTAL_START)) s. Logs: $LOGDIR"
    if [ -n "$FAILED" ]; then
        echo "RESULT: FAILED at '$FAILED' (the following checks were not run)."
    elif printf '%s\n' "${RESULTS[@]}" | grep -q '^SKIPPED$'; then
        echo "RESULT: all checks run passed, but some were SKIPPED (see above): not the full list."
    else
        echo "RESULT: all checks passed."
    fi
}

on_interrupt() { echo; echo "Interrupted."; FAILED="${FAILED:-interrupted}"; summary; exit 130; }
trap on_interrupt INT TERM

skip() { # name reason
    NAMES+=("$1"); RESULTS+=("SKIPPED"); TIMES+=("0"); NOTES+=("$2")
    echo "--- SKIPPED: $1 ($2)"
}

# run <name> <command...> : output goes to the log (and the terminal, shortened on failure).
run() {
    local name=$1; shift
    N=$((N + 1))
    local log
    log=$(printf '%s/%02d-%s.log' "$LOGDIR" "$N" "$name")
    echo "--- [$N] $name: $*"
    local start=$SECONDS rc
    "$@" >"$log" 2>&1
    rc=$?
    NAMES+=("$name"); TIMES+=("$((SECONDS - start))")
    if [ $rc -eq 0 ]; then
        RESULTS+=("OK"); NOTES+=("")
        echo "    OK ($((SECONDS - start)) s)"
    else
        RESULTS+=("FAILED"); NOTES+=("exit $rc, see $log")
        FAILED=$name
        echo "    FAILED (exit $rc). Last lines of $log:"
        tail -n 40 "$log" | sed 's/^/    | /'
        summary
        exit 1
    fi
}

# --- Preliminary checks -------------------------------------------------------------------
for tool in cargo rustc rustup; do
    command -v "$tool" >/dev/null || { echo "Missing tool: $tool" >&2; exit 2; }
done
MSRV=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
[ -n "$MSRV" ] || { echo "rust-version not found in Cargo.toml" >&2; exit 2; }
echo "Compiler: $(rustc --version) | MSRV (Cargo.toml): $MSRV | commit: $(git rev-parse --short HEAD 2>/dev/null)"
echo "Reminder: the CI uses the latest stable; this script does not run 'rustup update stable' (network)."
git diff --quiet HEAD 2>/dev/null || echo "Note: the working tree has uncommitted changes (they are tested as they are)."

# Everything except the deny refresh runs without network access.
export CARGO_NET_OFFLINE=true

# --- 1. Clippy (same command as the CI: no --release, warning = failure) -----------------
run clippy cargo clippy --all-targets -- -D warnings

# --- 2. typos (CI job; exceptions in _typos.toml) ----------------------------------------
if command -v typos >/dev/null; then
    # Tracked files and new files not yet added (what the CI will see once they are
    # committed); ignored files (.gitignore, .git/info/exclude: private notes) are not checked.
    typos_files() { git ls-files -z --cached --others --exclude-standard | xargs -0 typos --force-exclude; }
    run typos typos_files
else
    skip typos "not installed (CI job 'typos')"
fi

# --- 3. zizmor (CI job; offline: online audits need the network and a token) -------------
if command -v zizmor >/dev/null; then
    run zizmor zizmor --offline .github/workflows
else
    skip zizmor "not installed (CI job 'zizmor'); nothing is installed by this script"
fi

# --- 4. cargo-deny, index and advisory database refreshed first (the only network step) --
# `cargo update --dry-run` refreshes the crates index without touching Cargo.lock: without it
# yanked crates are judged on a stale cache and the CI sees what the local run does not.
if command -v cargo-deny >/dev/null; then
    deny_refresh() {
        CARGO_NET_OFFLINE=false cargo update --dry-run \
            && CARGO_NET_OFFLINE=false cargo deny fetch \
            && CARGO_NET_OFFLINE=false cargo deny check advisories licenses sources bans
    }
    run deny deny_refresh
else
    skip deny "cargo-deny not installed (CI job 'deny')"
fi

# --- 5. MSRV (version read from Cargo.toml, like the CI) ---------------------------------
if rustup toolchain list | grep -q "^$MSRV"; then
    run msrv cargo "+$MSRV" check --locked --all-targets
else
    FAILED="msrv"
    NAMES+=("msrv"); RESULTS+=("FAILED"); TIMES+=("0")
    NOTES+=("toolchain $MSRV missing: rustup toolchain install $MSRV --profile minimal")
    echo "Toolchain $MSRV is not installed (network needed, not done here): rustup toolchain install $MSRV --profile minimal"
    summary
    exit 1
fi

# --- 6. Tests ----------------------------------------------------------------------------
run tests cargo test --release

# --- 7. Without AVX2 (fallback kernels; CI step 'Tests without AVX2') --------------------
run tests-no-avx2 env RUSTFLAGS="--cfg bt_no_avx2" cargo test --release --target-dir target/no-avx2

# --- 8. testdata snapshots (ignored by default; local only) ------------------------------
if [ -d testdata ]; then
    # INSTA_UPDATE=no: a difference fails without writing any .snap.new file.
    run snapshots-testdata env INSTA_UPDATE=no cargo test --release --test snapshots -- --ignored
else
    FAILED="snapshots-testdata"
    NAMES+=("snapshots-testdata"); RESULTS+=("FAILED"); TIMES+=("0"); NOTES+=("testdata/ missing")
    echo "testdata/ is missing: the snapshots on real shows cannot run."
    summary
    exit 1
fi

# --- 9. Windows tests under Wine (CI job 'windows' runs the same tests on real Windows) --
if command -v wine >/dev/null && rustup target list --installed | grep -q '^x86_64-pc-windows-gnu$'; then
    run wine env CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine WINEDEBUG=-all \
        WINEDLLOVERRIDES="mscoree,mshtml=" INSTA_UPDATE=no \
        cargo test --release --target x86_64-pc-windows-gnu
else
    FAILED="wine"
    NAMES+=("wine"); RESULTS+=("FAILED"); TIMES+=("0"); NOTES+=("wine or target x86_64-pc-windows-gnu missing")
    echo "Wine or the Rust target x86_64-pc-windows-gnu is missing: the Windows tests cannot run."
    summary
    exit 1
fi

summary
[ -z "$FAILED" ]
