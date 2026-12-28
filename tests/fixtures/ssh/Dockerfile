FROM lscr.io/linuxserver/openssh-server@sha256:8dd932153acfe9701ede47c0ace689f1230494f891a12171be7ac88de77b5e4d

# The suite deliberately fails authentication (unauthorized keys, wrong passwords), and
# sshd's per-source penalties would throttle the test runner's later connections.
# The image copies this file to /config/sshd/sshd_config on startup.
RUN printf '\nPerSourcePenalties no\n' >> /etc/ssh/sshd_config
