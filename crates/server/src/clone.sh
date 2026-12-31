# Clones the repository $1 into the workspace, from the branch $2 if there is one. Runs in
# the sandbox, and starts in the workspace. If the session shares that with others, it makes
# the folder $3 for it. If not, nothing else has happened there yet. With an address in $4, Git asks there instead,
# and the server gets the repository. The clone itself keeps the first one.

# An earlier try may still be ending, if the connection to it was lost. In a shared sandbox,
# others may clone at the same time, so this looks for the session at the start of the value.
session=${3:+${SWARM_CLONE%.*}.}
earlier() {
  for process in /proc/[0-9]*; do
    grep -qa "^SWARM_CLONE=$session\|.SWARM_CLONE=$session" "$process/environ" &&
      ! grep -qa "SWARM_CLONE=$SWARM_CLONE" "$process/environ" &&
      echo "${process#/proc/}"
  done 2>/dev/null
}
while left=$(earlier) && [ -n "$left" ]; do
  kill -KILL $left 2>/dev/null
  sleep 0.1
done

command -v git >/dev/null || exit 90
empty() { rm -rf -- ..?* .[!.]* *; }
started=
if [ -n "$3" ]; then
  # Only an earlier try could have made it, because the agent waits for this.
  rm -rf -- "$3" && mkdir -- "$3" && cd -- "$3" || exit
else
  # Only there if an earlier try was interrupted, or if nobody heard that it was done.
  started="$HOME/.swarm-clone"
  if [ -e "$started" ]; then
    empty
  elif [ -n "$(ls -A)" ]; then
    exit 91
  fi
  : >"$started" || exit
fi

# Our helper listens at that address. It may have just started again, such as after the host's worker did, and then
# needs a moment. This is its port in the kernel's list of what listens. After ten seconds, Git says what is wrong.
tries=0
while [ -n "$4" ] && [ $tries -lt 100 ] && ! grep -q ": 0100007F:0C39 [0-9A-F:]* 0A " /proc/net/tcp 2>/dev/null; do
  tries=$((tries + 1))
  sleep 0.1
done

# No file may be larger than 2 GB, in blocks of 512 bytes.
ulimit -f 4194304 2>/dev/null
# Nothing here may run programs, ask for passwords or get anything from elsewhere. Only our own
# helper may answer, and the server decides whether there is a login for this. It is next to the
# settings that it gives to git.
helper="${GIT_CONFIG_SYSTEM%/*}/helper"
git -c credential.helper= -c "credential.https://github.com.helper=$helper git-login" \
  -c core.hooksPath=/dev/null -c core.fsmonitor=false -c submodule.recurse=false \
  -c filter.lfs.smudge= -c filter.lfs.process= -c filter.lfs.required=false \
  -c http.lowSpeedLimit=1000 -c http.lowSpeedTime=60 -c advice.detachedHead=false \
  ${4:+-c} ${4:+"url.$4.insteadOf=$1"} ${4:+-c} ${4:+"http.$4.proxy="} \
  clone --quiet --template= --no-recurse-submodules --depth 50 ${2:+"--branch=$2"} -- "$1" .
result=$?
if [ $result != 0 ]; then
  empty
  [ -z "$started" ] || rm -f "$started"
fi
exit $result
