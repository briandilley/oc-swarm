# Says what the server can't know of a sandbox: its system, whether its programs are root, and which of
# these tools it has. Prints a line for each.

if [ -r /etc/os-release ]; then
  (. /etc/os-release && echo "system $NAME $VERSION_ID")
elif command -v sw_vers >/dev/null; then
  echo "system macOS $(sw_vers -productVersion)"
fi
echo "user $(id -u)"
for tool in apt-get apk dnf mise uv ffmpeg; do
  if command -v "$tool" >/dev/null; then echo "tool $tool"; fi
done
