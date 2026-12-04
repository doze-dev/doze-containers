#!/bin/sh
# doze-containers, before its files are unpacked. One job: tell the postinstall whether this is an upgrade, so that an
# upgrade keeps the socket as the administrator left it (disabled stays disabled) while an install, a reinstall after
# a remove included, enables it. Debian says which in $1 (install or upgrade); rpm counts the installs after this one
# ($1 = 1 install, 2 or more upgrade). Debian's postinst cannot tell a reinstall after `apt remove` (configure with
# the old version) from an upgrade (the same arguments), hence this mark.
mark=/run/doze-containers.pkg-upgrade
rm -f "$mark"
case "${1:-}" in
  upgrade) touch "$mark" 2>/dev/null || true ;;
  [2-9]|[1-9][0-9]*) touch "$mark" 2>/dev/null || true ;;
esac
exit 0
