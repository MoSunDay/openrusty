#!/usr/bin/env bash
#
# install-service.sh - Install the OpenRusty gateway (+ optional demo echo
# upstreams) as systemd services that start now and on boot. Idempotent:
# safe to re-run; re-runs rewrite the unit files and restart all units so
# new binaries are picked up.
#
# Installs:
#   /etc/systemd/system/openrusty.service         (the gateway)
#   /etc/systemd/system/openrusty.socket          (socket activation)
#   enables+starts openrusty.socket and openrusty.service. systemd binds
#   the listeners and hands the fds to the gateway via LISTEN_FDS; without
#   them the gateway binds the ports itself.
#
#   Demo echo upstreams are opt-in via OPENRUSTY_DEMO_ECHO=1 (needs the
#   echo_upstream example binary): installs the template unit
#   /etc/systemd/system/openrusty-echo@.service and enables+starts
#   openrusty-echo@9001/9002/9003. Without the flag, echo units left by an
#   earlier install are disabled/removed and the gateway unit does not
#   reference them.
#
# Before touching systemd the script dry-runs `openrusty -t` on the config
# (parse + validate + compile every plugin) and refuses an empty plugin set.
#
set -euo pipefail

REPO_DIR="/root/openrusty"
GATEWAY_BIN="$REPO_DIR/target/release/openrusty"
ECHO_BIN="$REPO_DIR/target/release/examples/echo_upstream"
CONFIG="$REPO_DIR/config/openrusty.toml"
ECHO_UNIT="/etc/systemd/system/openrusty-echo@.service"
GATEWAY_UNIT="/etc/systemd/system/openrusty.service"
SOCKET_UNIT="/etc/systemd/system/openrusty.socket"
# Demo echo upstreams are opt-in (see header): a production install gets the
# gateway only and never needs the echo_upstream example binary.
DEMO_ECHO="${OPENRUSTY_DEMO_ECHO:-0}"
ECHO_INSTANCES=()
if [[ "$DEMO_ECHO" == "1" ]]; then
  ECHO_INSTANCES=(openrusty-echo@9001 openrusty-echo@9002 openrusty-echo@9003)
fi
ECHO_UNITS=""
for u in "${ECHO_INSTANCES[@]}"; do ECHO_UNITS+="$u.service "; done
ECHO_UNITS="${ECHO_UNITS% }"

fail() { echo "ERROR: $*" >&2; exit 1; }

# Effective gateway listeners of a TOML config, in file order, deduped:
# the `listen` under [server] plus every `listen` inside
# [[server.listeners]] blocks. Commented lines and other tables are
# ignored. Prints one host:port value per line (stdout).
extract_listeners() {
  awk '
    /^[[:space:]]*#/ { next }
    /^[[:space:]]*\[/ {
      table = $0
      sub(/^[[:space:]]*\[\[?/, "", table)
      sub(/\]\]?[[:space:]]*(#.*)?$/, "", table)
      gsub(/[[:space:]]/, "", table)
      next
    }
    table != "server" && table != "server.listeners" { next }
    $0 !~ /^[[:space:]]*listen[[:space:]]*=/ { next }
    {
      val = $0
      sub(/^[[:space:]]*listen[[:space:]]*=[[:space:]]*/, "", val)
      quote = substr(val, 1, 1)
      if (quote != "\"" && quote != "\047") next
      val = substr(val, 2)
      end = index(val, quote)
      if (end < 2) next
      val = substr(val, 1, end - 1)
      if (val != "" && !seen[val]++) print val
    }
  ' "$1"
}

# --- 1. must run as root (systemd unit installation requires it) -----------
[[ $(id -u) -eq 0 ]] || fail "must run as root (try: sudo bash $0)"

# --- 2. release binaries must exist -----------------------------------------
missing=0
REQUIRED_BINS=("$GATEWAY_BIN")
build_hint="  cargo build --release -p openrusty-server"
if [[ "$DEMO_ECHO" == "1" ]]; then
  REQUIRED_BINS+=("$ECHO_BIN")
  build_hint+=$'\n'"  cargo build --release -p openrusty-server --example echo_upstream"
fi
for bin in "${REQUIRED_BINS[@]}"; do
  if [[ ! -x "$bin" ]]; then
    echo "missing binary: $bin" >&2
    missing=1
  fi
done
if [[ $missing -ne 0 ]]; then
  fail "release binaries not found. Build them first:
  cd $REPO_DIR
$build_hint"
fi
[[ -f "$CONFIG" ]] || fail "runtime config $CONFIG not found (copy config/openrusty.example.toml)"

# --- 2b. dry-run config + plugin set from the service's cwd -----------------
# `openrusty -t` parses/validates the config and compiles every plugin in
# [plugins] dir (relative to WorkingDirectory, hence the cd). It accepts a
# missing/empty dir like server boot does, but a service with zero plugins
# is almost certainly a setup mistake (fresh checkout: build/plugins-enabled
# does not exist yet), so that case is rejected here.
DRY_RUN="$(cd "$REPO_DIR" && "$GATEWAY_BIN" -t "$CONFIG" 2>&1)" \
  || fail "config/plugin dry-run failed (openrusty -t $CONFIG):
$DRY_RUN"
echo "$DRY_RUN"
if ! grep -Eq '^plugins[[:space:]]+[1-9][0-9]*:' <<<"$DRY_RUN"; then
  fail "no plugins enabled in $CONFIG ([plugins] dir). Build and enable them first:
  bash scripts/build-plugins.sh
  mkdir -p build/plugins-enabled
  ln -sfn ../plugins/<name>.wasm build/plugins-enabled/<name>.wasm   # see README"
fi

# --- 3. demo echo upstream template unit (opt-in) ---------------------------
if [[ "$DEMO_ECHO" == "1" ]]; then
cat > "$ECHO_UNIT" << UNIT
# OpenRusty demo echo upstream (template). %i is the port / node id.
[Unit]
Description=OpenRusty demo echo upstream on port %i
After=network.target

[Service]
Type=simple
ExecStart=$ECHO_BIN 127.0.0.1:%i node%i
Restart=on-failure

[Install]
WantedBy=multi-user.target
UNIT
echo "wrote $ECHO_UNIT"
else
  # Not opted in: retire demo units left behind by an earlier install. The
  # instances are stopped/disabled here; their failed state is cleared in
  # step 6 after daemon-reload.
  shopt -s nullglob
  for link in /etc/systemd/system/multi-user.target.wants/openrusty-echo@*.service; do
    systemctl disable --now "$(basename "$link")" >/dev/null 2>&1 || true
  done
  shopt -u nullglob
  rm -f "$ECHO_UNIT"
  echo "demo echo upstreams not requested (OPENRUSTY_DEMO_ECHO!=1): openrusty-echo@* disabled, $ECHO_UNIT removed if present"
fi

# --- 4. write the gateway unit ----------------------------------------------
AFTER_ECHO=""
WANTS_ECHO=""
if [[ "$DEMO_ECHO" == "1" ]]; then
  AFTER_ECHO=" $ECHO_UNITS"
  WANTS_ECHO="Wants=$ECHO_UNITS"
fi
cat > "$GATEWAY_UNIT" << UNIT
# OpenRusty gateway. WorkingDirectory is required: the config references
# a plugin dir relative to the repo (build/plugins-enabled).
[Unit]
Description=OpenRusty WASM plugin gateway
# systemd binds the listeners (openrusty.socket) and passes the fds via
# LISTEN_FDS; the gateway adopts them, or binds the ports itself if absent.
Requires=openrusty.socket
After=network.target openrusty.socket$AFTER_ECHO
$WANTS_ECHO

[Service]
Type=simple
WorkingDirectory=$REPO_DIR
ExecStart=$GATEWAY_BIN $CONFIG
Restart=on-failure
LimitNOFILE=65535
# The ports are bound by systemd, not the gateway, so the gateway can run
# unprivileged once a dedicated user exists - uncomment to drop privileges:
# User=openrusty

[Install]
WantedBy=multi-user.target
UNIT
echo "wrote $GATEWAY_UNIT"

# --- 5. write the socket activation unit ------------------------------------
# One ListenStream per effective listener (extract_listeners), config order.
# Re-run this script whenever the listeners in $CONFIG change.
mapfile -t LISTENERS < <(extract_listeners "$CONFIG")
[[ ${#LISTENERS[@]} -gt 0 ]] || \
  fail "no listeners found in $CONFIG (expected listen = \"host:port\" under [server] or [[server.listeners]])"
{
  echo "# OpenRusty gateway socket activation (generated by install-service.sh)."
  echo "# Must stay in sync with the listen entries in $CONFIG."
  echo "[Socket]"
  for listener in "${LISTENERS[@]}"; do
    echo "ListenStream=$listener"
  done
  echo "Backlog=511"
  echo
  echo "[Install]"
  echo "WantedBy=sockets.target"
} > "$SOCKET_UNIT"
echo "wrote $SOCKET_UNIT (${#LISTENERS[@]} listener(s): ${LISTENERS[*]})"

# --- 6. reload systemd, enable and (re)start everything ---------------------
systemctl daemon-reload
if [[ "$DEMO_ECHO" != "1" ]]; then
  # Clear the failed state of demo instances retired in step 3.
  systemctl reset-failed 'openrusty-echo@*.service' >/dev/null 2>&1 || true
fi
systemctl enable openrusty.socket

for unit in "${ECHO_INSTANCES[@]}"; do
  systemctl enable "$unit.service"
  # restart (not start) so re-runs pick up freshly built binaries
  systemctl restart "$unit.service"
done
systemctl enable openrusty.service
# Safe order for re-runs: stop the gateway first (it may hold the ports
# itself when it started standalone), then let systemd (re)bind the
# listeners, then restart the gateway on the inherited fds.
systemctl stop openrusty.service || true
systemctl restart openrusty.socket
systemctl restart openrusty.service

# --- 7. report ---------------------------------------------------------------
echo
echo "unit status (is-enabled / is-active):"
report_units=()
for unit in "${ECHO_INSTANCES[@]}"; do report_units+=("$unit.service"); done
report_units+=(openrusty.socket openrusty.service)
for unit in "${report_units[@]}"; do
  enabled=$(systemctl is-enabled "$unit" 2>/dev/null || true)
  active=$(systemctl is-active "$unit" 2>/dev/null || true)
  printf '  %-28s %-10s %s\n' "$unit" "$enabled" "$active"
done

echo
echo "done. check logs with: journalctl -u openrusty -f"

# Only relevant for deployments that opt into server.log_file; the default
# unit logs to stdout, which journald rotates on its own.
if grep -q '^[[:space:]]*log_file[[:space:]]*=' "$CONFIG" 2>/dev/null; then
  echo
  echo "note: server.log_file is set - logs go to the file, not the journal."
  echo "rotate it with /etc/logrotate.d/openrusty (rename + SIGUSR1 reopen,"
  echo "no copytruncate), e.g.:"
  echo '  /var/log/openrusty/*.log {'
  echo '      daily'
  echo '      rotate 14'
  echo '      compress'
  echo '      missingok'
  echo '      notifempty'
  echo '      sharedscripts'
  echo '      postrotate'
  echo '          systemctl kill -s SIGUSR1 openrusty.service'
  echo '      endscript'
  echo '  }'
fi
