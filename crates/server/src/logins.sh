# Whether a login that someone made in their sandbox still works, in one word. Nothing that the
# tools say leaves the sandbox. Runs in "/", so that settings of a project don't count.
cd / || exit
say() { echo "$1"; exit; }
command -v "$1" >/dev/null || say missing
# Tools keep caches and notes about themselves here, and answer from them.
notes=$(mktemp -d) || say unknown
trap 'rm -rf "$notes"' EXIT

npm_login() {
  export npm_config_cache="$notes" npm_config_logs_max=0 npm_config_update_notifier=false
  export npm_config_fetch_retries=0 npm_config_fetch_timeout=15000 npm_config_loglevel=http
  said=$(npm whoami 2>&1 >/dev/null) && code=0 || code=$?
  case "$code $said" in
    # Without this, it only read a name from its settings.
    "0 "*"fetch GET 200 "*) say works ;;
    *ENEEDAUTH*) say none ;;
    *E401*) say ended ;;
  esac
  say unknown
}

gh_login() {
  # Ours would answer with the login of the Git connection. The sandbox helper puts it first.
  ours=$(command -v gh)
  PATH=${PATH#"${ours%/*}:"}
  command -v gh >/dev/null || say missing
  export XDG_STATE_HOME="$notes" XDG_CACHE_HOME="$notes"
  export GH_NO_UPDATE_NOTIFIER=1 GH_PROMPT_DISABLED=1 GH_TELEMETRY=false DO_NOT_TRACK=1
  case $(gh auth status --help 2>&1) in
    *--no-refresh*)
      # It renews logins otherwise, and could lose one if it ends in the middle of that.
      say "$(gh auth status --hostname github.com --active --no-refresh --json hosts --jq '
        [.hosts[][]][0] | if . == null then "none" elif .state == "success" then "works"
        elif .refreshable or (.error // "" | contains("HTTP 401") | not) then "unknown"
        else "ended" end' 2>/dev/null)" ;;
    *refresh*) say unknown ;;
  esac
  said=$(gh api --hostname github.com rate_limit --silent 2>&1) && code=0 || code=$?
  case "$code $said" in
    "0 "*) say works ;;
    "4 "*) say none ;;
    *"HTTP 401"*) say ended ;;
  esac
  say unknown
}

"$1_login"
