# The original keeps files in a volume, which the worker refuses. The certificate of the
# Git host in the tests is only good for this.
FROM scratch
COPY --from=alpine/git:2.49.1 / /
ENV PATH=/usr/local/bin:/usr/bin:/bin
RUN git config --system http.https://git.test/.sslVerify false
