#!/usr/bin/env bash
set -euo pipefail
export PATH="$HOME/.local/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"

log() { printf '[fetch-harness] %s\n' "$*" >&2; }
die() { log "ERROR: $*"; exit 1; }

usage() {
  cat >&2 <<'EOF'
Usage: fetch-harness.sh --bin <desktop-harness|bs-harness|mobile-harness> [options]
  --sha <rev>               Target commit/rev (default: HEAD)
  --repo-dir <path>         Git repository path (default: current git root)
  --gh-repo <owner/name>    GitHub repository override (default: toeverything/AFFiNE)
  --branch <name>           Trunk branch for CI lookup (default: darksky/np/nc)
  --workflow <file>         Workflow filename override
  --artifact <name>         Artifact name override
  --fallback-latest-green   Fallback to latest green trunk run if exact SHA missing
  --no-build                Fail instead of falling back to Tier 2 cargo build
  --check-env               Verify Linux x86_64, glibc >= 2.39, Lavapipe, and CJK font
EOF
}

BIN="" SHA="HEAD" REPO_DIR="" GH_REPO="toeverything/AFFiNE" BRANCH="darksky/np/nc" WF="" ARTIFACT="" FALLBACK_LATEST=0 NO_BUILD=0 CHECK_ENV=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --bin|--sha|--repo-dir|--gh-repo|--branch|--workflow|--artifact)
      [ "$#" -ge 2 ] || die "missing argument for $1"
      case "$1" in
        --bin) BIN="$2" ;; --sha) SHA="$2" ;; --repo-dir) REPO_DIR="$2" ;; --gh-repo) GH_REPO="$2" ;;
        --branch) BRANCH="$2" ;; --workflow) WF="$2" ;; --artifact) ARTIFACT="$2" ;;
      esac
      shift 2 ;;
    --fallback-latest-green) FALLBACK_LATEST=1; shift ;;
    --no-build) NO_BUILD=1; shift ;;
    --check-env) CHECK_ENV=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

GLIBC_OK=0
os=$(uname -s); arch=$(uname -m)
if [ "$os" != "Linux" ] || [ "$arch" != "x86_64" ]; then
  [ "$CHECK_ENV" -eq 1 ] && die "unsupported host: $os/$arch (need Linux/x86_64)"
  log "host is $os/$arch; skipping Tier 1 CI download"
else
  glibc_ver=$((ldd --version 2>&1 || true) | awk 'NR==1{print $NF}')
  if awk -v v="$glibc_ver" 'BEGIN{split(v,a,"."); exit !(a[1]>2 || (a[1]==2 && a[2]>=39))}' 2>/dev/null; then
    GLIBC_OK=1
  else
    log "glibc $glibc_ver < 2.39; skipping Tier 1 CI download"
  fi
  if ! compgen -G "/usr/share/vulkan/icd.d/*lvp*.json" >/dev/null || [ ! -f /usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc ]; then
    if sudo -n true 2>/dev/null; then
      log "installing missing Lavapipe Vulkan ICD and Noto CJK/Emoji fonts"
      sudo -n apt-get update -qq >&2 && sudo -n apt-get install -y -qq mesa-vulkan-drivers libvulkan1 fonts-noto-cjk fonts-noto-color-emoji >&2
    else
      die "missing Lavapipe ICD or NotoSansCJK-Regular.ttc; run: sudo apt-get install -y mesa-vulkan-drivers libvulkan1 fonts-noto-cjk fonts-noto-color-emoji"
    fi
  fi
  # Devanagari text, such as the Hindi row of the language menu, shows boxes without one of
  # these fonts. `ui_tokens::linux_script_font_bytes` reads the same paths.
  if [ ! -f /usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf ] \
    && [ ! -f /usr/share/fonts/truetype/lohit-devanagari/Lohit-Devanagari.ttf ]; then
    log "installing the missing Lohit Devanagari font"
    { sudo -n apt-get update -qq && sudo -n apt-get install -y -qq fonts-lohit-deva; } >&2 \
      || log "Devanagari text will show boxes; run: sudo apt-get install -y fonts-lohit-deva"
  fi
  [ "$CHECK_ENV" -eq 1 ] && { log "env ok: Linux/x86_64 glibc=$glibc_ver tier1=$GLIBC_OK"; exit 0; }
fi
[ -n "$BIN" ] || die "--bin is required"

case "$BIN" in
  desktop-harness) DEF_WF="native-playground.yml"; DEF_ARTIFACT="harness-linux-x64-desktop"; PKG="affine-desktop" ;;
  bs-harness)      DEF_WF="native-playground.yml"; DEF_ARTIFACT="harness-linux-x64-bs";      PKG="playground" ;;
  mobile-harness)  DEF_WF="np-mobile.yml";         DEF_ARTIFACT="harness-linux-x64-mobile";  PKG="affine-mobile" ;;
  *) die "unsupported --bin: $BIN" ;;
esac
[ -n "$WF" ] || WF="$DEF_WF"
[ -n "$ARTIFACT" ] || ARTIFACT="$DEF_ARTIFACT"

[ -n "$REPO_DIR" ] || REPO_DIR=$(git rev-parse --show-toplevel 2>/dev/null || true)
TARGET_SHA=""
if [ -n "$REPO_DIR" ]; then
  TARGET_SHA=$(git -C "$REPO_DIR" rev-parse --verify "${SHA}^{commit}" 2>/dev/null) || die "invalid rev: $SHA"
  EFFECTIVE_UI_SHA=$(git -C "$REPO_DIR" log -n 1 --format=%H "$TARGET_SHA" -- blocksuite packages/ui packages/frontend packages/common/store packages/common/i18n tools/frame-audit Cargo.toml Cargo.lock 2>/dev/null || true)
  [ -n "$EFFECTIVE_UI_SHA" ] || EFFECTIVE_UI_SHA="$TARGET_SHA"
else
  [ "$SHA" != "HEAD" ] || die "--repo-dir required when --sha is HEAD"
  EFFECTIVE_UI_SHA="$SHA"
fi

CACHE_ROOT="/var/tmp/affine-harness-bin"
CACHE_DIR="$CACHE_ROOT/$EFFECTIVE_UI_SHA"
CACHE_BIN="$CACHE_DIR/$BIN"

prune_cache() {
  local old
  while IFS= read -r old; do
    [ -n "$old" ] && rm -rf -- "$old"
  done < <(ls -1dt "$CACHE_ROOT"/*/ 2>/dev/null | tail -n +5 || true)
}

if [ -x "$CACHE_BIN" ]; then
  touch "$CACHE_DIR" "$CACHE_BIN"
  log "cache hit: $CACHE_BIN"
  printf '%s\n' "$CACHE_BIN"
  exit 0
fi

if [ "$GLIBC_OK" -eq 1 ] && command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  RUN_IDS=$(gh run list -R "$GH_REPO" --workflow "$WF" --branch "$BRANCH" --event push --commit "$EFFECTIVE_UI_SHA" --status success --json databaseId --jq '.[0].databaseId // empty' 2>/dev/null || true)
  if [ -z "$RUN_IDS" ] && [ "$FALLBACK_LATEST" -eq 1 ]; then
    RUN_IDS=$(gh run list -R "$GH_REPO" --workflow "$WF" --branch "$BRANCH" --event push --status success --limit 5 --json databaseId --jq '.[].databaseId' 2>/dev/null || true)
  fi
  if [ -n "$RUN_IDS" ]; then
    TMP_DIR=$(mktemp -d /var/tmp/affine-harness-dl.XXXXXX)
    trap 'rm -rf -- "${TMP_DIR:-}"' EXIT
    for RUN_ID in $RUN_IDS; do
      rm -rf -- "$TMP_DIR"/*
      log "trying $ARTIFACT from $GH_REPO run $RUN_ID (ui_sha=$EFFECTIVE_UI_SHA)"
      if gh run download "$RUN_ID" -R "$GH_REPO" -n "$ARTIFACT" -D "$TMP_DIR" >&2 && (cd "$TMP_DIR" && sha256sum -c sha256sums.txt >&2); then
        DL_SHA=$(tr -d '[:space:]' < "$TMP_DIR/sha.txt" 2>/dev/null || true)
        [ -n "$DL_SHA" ] || DL_SHA="$EFFECTIVE_UI_SHA"
        DL_CACHE_DIR="$CACHE_ROOT/$DL_SHA"
        DL_CACHE_BIN="$DL_CACHE_DIR/$BIN"
        mkdir -p "$DL_CACHE_DIR"
        for f in "$TMP_DIR"/*-harness; do
          [ -f "$f" ] || continue
          b=$(basename "$f")
          chmod +x "$f" && mv -f "$f" "$DL_CACHE_DIR/$b.tmp.$$" && mv -f "$DL_CACHE_DIR/$b.tmp.$$" "$DL_CACHE_DIR/$b"
        done
        touch "$DL_CACHE_DIR" && prune_cache
        [ -x "$DL_CACHE_BIN" ] && { printf '%s\n' "$DL_CACHE_BIN"; exit 0; }
      fi
    done
    log "Tier 1 download or checksum verification failed; falling back"
  else
    log "no green CI run for $EFFECTIVE_UI_SHA ($WF)"
  fi
else
  log "Tier 1 unavailable (glibc_ok=$GLIBC_OK, gh_auth=$(command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1 && echo 1 || echo 0))"
fi

[ "$NO_BUILD" -eq 0 ] || die "no cached/CI binary for $BIN (ui_sha=$EFFECTIVE_UI_SHA) and --no-build set"
[ -n "$REPO_DIR" ] || die "--repo-dir required for Tier 2 build"
HEAD_SHA=$(git -C "$REPO_DIR" rev-parse HEAD 2>/dev/null || true)
[ "$HEAD_SHA" = "$TARGET_SHA" ] || die "worktree HEAD ($HEAD_SHA) != requested SHA ($TARGET_SHA); checkout target commit or pass --no-build"

log "building $BIN via Tier 2 warm slot (ui_sha=$EFFECTIVE_UI_SHA)"
OUT_BIN=""
(
  flock 9
  export CARGO_ENCODED_RUSTFLAGS=""
  export CARGO_TARGET_DIR="/var/tmp/affine-riir-harness-target"
  cargo build --locked --manifest-path "$REPO_DIR/packages/frontend/Cargo.toml" -p "$PKG" --features harness --bin "$BIN" >&2
  if [ -n "$(git -C "$REPO_DIR" status --porcelain --untracked-files=no)" ]; then
    log "dirty tracked files; skipping shared cache write"
  else
    mkdir -p "$CACHE_DIR"
    cp -f "$CARGO_TARGET_DIR/debug/$BIN" "$CACHE_BIN.tmp.$$"
    chmod +x "$CACHE_BIN.tmp.$$"
    mv -f "$CACHE_BIN.tmp.$$" "$CACHE_BIN"
    touch "$CACHE_DIR" && prune_cache
  fi
) 9>/var/tmp/affine-riir-harness.lock
[ -n "$(git -C "$REPO_DIR" status --porcelain --untracked-files=no)" ] && OUT_BIN="/var/tmp/affine-riir-harness-target/debug/$BIN" || OUT_BIN="$CACHE_BIN"
printf '%s\n' "$OUT_BIN"
