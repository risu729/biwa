FROM lscr.io/linuxserver/openssh-server@sha256:a4fbc36e47f31ff1c2283d010e71f8b6579e546b4cba90dde14610eeb710dc05

# The suite deliberately fails authentication (unauthorized keys, wrong passwords), and
# sshd's per-source penalties would throttle the test runner's later connections.
# The image copies this file to /config/sshd/sshd_config on startup.
RUN printf '\nPerSourcePenalties no\n' >> /etc/ssh/sshd_config
