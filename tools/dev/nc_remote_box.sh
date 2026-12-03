#!/bin/bash
# nc-remote build box: user-data, run as root on every launch (also from the
# baked AMI). It sets the two limits that hold even if the PC goes away:
#   1. the hard lifetime (`shutdown -h +LIFETIME_MINUTES`; the instance's
#      shutdown behaviour is terminate);
#   2. the idle watchdog: a systemd timer that, once a minute, shuts the box
#      down when no job slot is held, no finished job's outputs wait to be
#      fetched, and nothing has touched the activity file for IDLE_MINUTES
#      (nc_remote_idle.sh; tools/dev/nc_remote.py, "Lifecycle").
# nc_remote.py substitutes the @...@ placeholders before launching.
set -eu

shutdown -h +@LIFETIME_MINUTES@

BOX=/home/ubuntu/ncbox
install -d -o ubuntu -g ubuntu "$BOX" "$BOX/slots" "$BOX/jobs"
# One slot per @JOBS_PER_SLOT@ vCPU of whichever type the fleet chose.
for slot in $(seq 0 $(( $(nproc) / @JOBS_PER_SLOT@ - 1 ))); do
  install -o ubuntu -g ubuntu -m 644 /dev/null "$BOX/slots/$slot"
done
# The idle clock starts at boot.
install -o ubuntu -g ubuntu -m 644 /dev/null "$BOX/activity"
# A user manager for ubuntu from boot, whether or not anyone is logged in: the jobs' memory
# caps are `systemd-run --user --scope` units (land.sh --verify, cargo-capped.sh), which
# failed with "Failed to connect to user scope bus" on a box without it (2026-12-03).
loginctl enable-linger ubuntu
# The jobs' Python packages: the ONE list, installed into the job venv at every launch, the
# baked AMI's included (2026-12-03: a replacement box from the AMI lacked orjson, which
# tools/bench/report.py imports). A fresh image has no venv yet: nc_remote_provision.sh makes
# it and installs this same file. Playwright is pinned there.
cat > "$BOX/requirements.txt" <<'NCBOX_REQUIREMENTS_EOF'
numpy
scipy
opencv-python-headless
xxhash
av
matplotlib
scikit-learn
optuna
pytest
pytest-xdist
orjson
pillow
lightgbm
NCBOX_REQUIREMENTS_EOF
chown ubuntu:ubuntu "$BOX/requirements.txt"
if [ -x "$BOX/venv/bin/pip" ]; then
  sudo -u ubuntu "$BOX/venv/bin/pip" install -q -r "$BOX/requirements.txt" ||
    echo "ncbox: pip install of $BOX/requirements.txt failed" >&2
fi

# The idle check itself: nc_remote_idle.sh, substituted here.
cat > /usr/local/sbin/ncbox-idle <<'NCBOX_IDLE_EOF'
@IDLE_SCRIPT@
NCBOX_IDLE_EOF
chmod 755 /usr/local/sbin/ncbox-idle

cat > /etc/systemd/system/ncbox-idle.service <<'EOF'
[Unit]
Description=nc-remote build box idle check
[Service]
Type=oneshot
ExecStart=/usr/local/sbin/ncbox-idle
EOF
cat > /etc/systemd/system/ncbox-idle.timer <<'EOF'
[Unit]
Description=nc-remote build box idle check, every minute
[Timer]
OnBootSec=2min
OnUnitActiveSec=1min
[Install]
WantedBy=timers.target
EOF
systemctl daemon-reload
systemctl enable --now ncbox-idle.timer
