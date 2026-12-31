
# Another Docker than Debian's, for ./check-install with MACHINE_DOCKER. It comes from Docker's own image, which has all of it.
COPY --from=docker:VERSION-dind /usr/local/bin/ /usr/local/bin/
COPY --from=docker:VERSION-dind /usr/local/libexec/docker/ /usr/local/libexec/docker/
# It has its own containerd, and would take Debian's older one if it finds that. Whoever updated from an older Docker keeps
# how that stored images, so this does too.
RUN systemctl mask containerd.service && rm -f /usr/bin/containerd* && mkdir -p /etc/systemd/system/docker.service.d /etc/docker \
  && printf '%s\n' '[Service]' ExecStart= 'ExecStart=/usr/local/bin/dockerd -H fd://' > /etc/systemd/system/docker.service.d/version.conf \
  && echo '{ "features": { "containerd-snapshotter": false } }' > /etc/docker/daemon.json
