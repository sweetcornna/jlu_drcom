#!/bin/sh
# Exercise recovery decisions with fixtures only. Never signal real processes.
set -eu
. ./drcom/files/etc/init.d/drcom
log_runtime() { :; }
write_port_state() { result=$1; }
kill() { echo "unexpected signal $*" >&2; exit 1; }
ss() { printf '%s\n' "$fixture"; }

fixture="UNCONN 0 0 0.0.0.0:6144 0.0.0.0:61440"
ensure_bind_port_available
test "$result" = free
fixture='UNCONN 0 0 0.0.0.0:61440 0.0.0.0:* users:(("other",pid=1,fd=3))'
if ensure_bind_port_available; then exit 1; fi
test "$result" = busy
fixture='udp 0 0 :::61440 :::* -'
if ensure_bind_port_available; then exit 1; fi
test "$result" = busy
fixture='udp 0 0 :::61440 :::* 123/drcom'
is_service_pid() { test "$1" = 123; }
kill() { test "$1" = -TERM && test "$2" = 123; fixture=""; }
sleep() { :; }
ensure_bind_port_available
test "$result" = recovered
echo "procd port recovery OK"
