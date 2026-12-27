# Clones the repository $1 into the workspace, from the branch $2 if there is one. Runs in
# the sandbox, where nothing else has happened yet.

# An earlier try may still be ending, if the connection to it was lost.
earlier() {
  for process in /proc/[0-9]*; do
    grep -qa '^SWARM_CLONE=\|.SWARM_CLONE=' "$process/environ" &&
      ! grep -qa "SWARM_CLONE=$SWARM_CLONE" "$process/environ" &&
      echo "${process#/proc/}"
  done 2>/dev/null
}
while left=$(earlier) && [ -n "$left" ]; do
  kill -KILL $left 2>/dev/null
  sleep 0.1
done

command -v git >/dev/null || exit 90
cd /workspace || exit
empty() { rm -rf -- ..?* .[!.]* *; }
# Only there if an earlier try was interrupted, or if nobody heard that it was done.
started="$HOME/.swarm-clone"
if [ -e "$started" ]; then
  empty
elif [ -n "$(ls -A)" ]; then
  exit 91
fi
: >"$started" || exit

# No file may be larger than 2 GB, in blocks of 512 bytes.
ulimit -f 4194304 2>/dev/null
# Nothing here may run programs, ask for passwords or get anything from elsewhere.
git -c credential.helper= -c core.hooksPath=/dev/null -c submodule.recurse=false \
  -c filter.lfs.smudge= -c filter.lfs.process= -c filter.lfs.required=false \
  -c http.lowSpeedLimit=1000 -c http.lowSpeedTime=60 -c advice.detachedHead=false \
  clone --quiet --template= --no-recurse-submodules --depth 50 ${2:+"--branch=$2"} -- "$1" .
result=$?
if [ $result != 0 ]; then
  empty
  rm -f "$started"
fi
exit $result
