#!/bin/sh
# Portable OpenSSH 10.6p2 for post-quantum SSH (scripts/pq_ssh.py says why): the
# mlkem768x25519-sha256 key exchange and ssh-mldsa44-ed25519 host and login keys.
# Ubuntu 24.04 ships OpenSSH 9.6, which has neither, so lab and fleet boxes build
# this at boot, and CI builds the client.
#
#   openssh-pq.sh client PREFIX          build ssh and ssh-keygen into PREFIX (no root)
#   openssh-pq.sh server USER 'PUBKEY'   as root: build into /opt/openssh-pq, make an ML-DSA
#                                        host key, let PUBKEY log in as USER, and replace the
#                                        distro's sshd on port 22 with one that accepts only
#                                        mlkem768x25519-sha256 and ssh-mldsa44-ed25519
#
# The tarball is checked against the SHA-256 published in the release notes
# (https://www.openssh.org/txt/release-10.6p2, base64 there, hex here) before
# it is extracted. Needs a C compiler and the zlib, libcrypto (and, for the
# server, PAM) headers: apt-get install build-essential zlib1g-dev libssl-dev libpam0g-dev.
set -eu
VERSION=10.6p2
SHA256=9ae44872090cf2f06b3cf9ff147e7f16f309671340763ed2f99248398ae29d5b
URL=https://cdn.openbsd.org/pub/OpenBSD/OpenSSH/portable/openssh-$VERSION.tar.gz
KEY=ssh-mldsa44-ed25519
KEX=mlkem768x25519-sha256
CIPHERS=chacha20-poly1305@openssh.com,aes256-gcm@openssh.com

die() { echo "openssh-pq: $*" >&2; exit 1; }

build() { # client|server PREFIX [configure args]
  mode=$1; prefix=$2; shift 2
  work=$(mktemp -d)
  curl -fsSL --retry 3 "$URL" -o "$work/openssh.tar.gz" || die "could not download $URL"
  got=$(sha256sum "$work/openssh.tar.gz" 2>/dev/null || shasum -a 256 "$work/openssh.tar.gz")
  [ "${got%% *}" = "$SHA256" ] || die "$URL has SHA-256 ${got%% *}, not $SHA256: refusing it"
  tar -xzf "$work/openssh.tar.gz" -C "$work"
  (cd "$work/openssh-$VERSION" &&
    ./configure -q --prefix="$prefix" --sysconfdir="$prefix/etc" "$@" >"$work/configure.log" 2>&1 &&
    make -s -j"$(nproc 2>/dev/null || sysctl -n hw.ncpu)" >"$work/make.log" 2>&1 &&
    if [ "$mode" = server ]; then make -s install-nokeys >"$work/install.log" 2>&1
    else mkdir -p "$prefix/bin" && cp ssh ssh-keygen scp sftp ssh-add ssh-agent "$prefix/bin/"; fi) \
    || { for f in "$work"/*.log; do tail -n 30 "$f"; done >&2; die "build failed (logs in $work)"; }
  rm -rf "$work"
  "$prefix/bin/ssh" -Q kex | grep -qx "$KEX" || die "the build has no $KEX"
  "$prefix/bin/ssh" -Q key | grep -qx "$KEY" || die "the build has no $KEY"
}

case "${1:-}" in
client)
  [ $# = 2 ] || die "usage: $0 client PREFIX"
  build client "$2"
  "$2/bin/ssh" -V ;;
server)
  [ $# = 3 ] || die "usage: $0 server USER 'PUBKEY'"
  [ "$(id -u)" = 0 ] || die "server needs root"
  user=$2; pubkey=$3
  case "$pubkey" in "$KEY "*) ;; *) die "the login key must be $KEY";; esac
  P=/opt/openssh-pq
  build server $P --with-pam --with-privsep-path=/run/sshd --with-privsep-user=sshd
  [ -f $P/etc/ssh_host_mldsa44_ed25519_key ] || $P/bin/ssh-keygen -q -t mldsa44-ed25519 -N '' -f $P/etc/ssh_host_mldsa44_ed25519_key
  cat > $P/etc/sshd_config <<EOF
# Post-quantum only: no curve25519/ECDH key exchange, no Ed25519, ECDSA or RSA keys.
HostKey $P/etc/ssh_host_mldsa44_ed25519_key
Ciphers $CIPHERS
KexAlgorithms $KEX
HostKeyAlgorithms $KEY
PubkeyAcceptedAlgorithms $KEY
CASignatureAlgorithms $KEY
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
UsePAM yes
PrintMotd no
AcceptEnv LANG LC_*
ClientAliveInterval 60
Subsystem sftp $P/libexec/sftp-server
EOF
  home=$(getent passwd "$user" | cut -d: -f6)
  [ -n "$home" ] || die "no user $user"
  install -d -m 700 -o "$user" -g "$user" "$home/.ssh"
  printf '%s\n' "$pubkey" > "$home/.ssh/authorized_keys"
  chown "$user:$user" "$home/.ssh/authorized_keys"; chmod 600 "$home/.ssh/authorized_keys"
  cat > /etc/systemd/system/sshd-pq.service <<EOF
[Unit]
Description=OpenSSH $VERSION, post-quantum only (scripts/openssh-pq.sh)
After=network.target
[Service]
RuntimeDirectory=sshd
RuntimeDirectoryPreserve=yes
ExecStartPre=$P/sbin/sshd -t -f $P/etc/sshd_config
ExecStart=$P/sbin/sshd -D -f $P/etc/sshd_config
ExecReload=/bin/kill -HUP \$MAINPID
Restart=on-failure
[Install]
WantedBy=multi-user.target
EOF
  $P/sbin/sshd -t -f $P/etc/sshd_config
  systemctl daemon-reload
  systemctl disable --now ssh.socket ssh.service >/dev/null 2>&1 || true
  systemctl mask ssh.socket ssh.service >/dev/null 2>&1 || true
  systemctl enable --now sshd-pq.service
  echo "openssh-pq: sshd $VERSION on port 22, host key $($P/bin/ssh-keygen -lf $P/etc/ssh_host_mldsa44_ed25519_key.pub)" ;;
*) die "usage: $0 client PREFIX | server USER 'PUBKEY'" ;;
esac
