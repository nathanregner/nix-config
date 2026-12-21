#!/usr/bin/env bash
# Creates a self-signed code-signing identity in the login keychain so locally
# re-signed apps (e.g. Alacritty) keep a stable designated requirement. macOS
# TCC grants such as Full Disk Access are then tied to this certificate instead
# of to a per-build ad-hoc code hash. The private key must stay in the keychain,
# so this cannot be done from Nix.
set -euo pipefail

NAME="${1:-Local Code Signing}"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"
DAYS=3650

if security find-identity -p codesigning "$KEYCHAIN" | grep -q "\"$NAME\""; then
  echo "Identity \"$NAME\" already exists:"
  security find-identity -p codesigning "$KEYCHAIN" | grep "\"$NAME\""
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pass="$(/usr/bin/openssl rand -hex 16)"

cat >"$work/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF

# /usr/bin/openssl is LibreSSL, whose PKCS#12 output macOS `security import`
# accepts; OpenSSL 3 from Nix defaults to ciphers it rejects.
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days "$DAYS" \
  -config "$work/openssl.cnf" \
  -keyout "$work/key.pem" -out "$work/cert.pem"
/usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
  -name "$NAME" -passout "pass:$pass" -out "$work/identity.p12"

security import "$work/identity.p12" -k "$KEYCHAIN" -P "$pass" \
  -T /usr/bin/codesign -T /usr/bin/security

# Prompts for your login password / Touch ID; without trust the identity is
# listed as CSSMERR_TP_NOT_TRUSTED and codesign refuses to use it.
security add-trusted-cert -r trustRoot -p codeSign -k "$KEYCHAIN" "$work/cert.pem"

echo
security find-identity -v -p codesigning "$KEYCHAIN"
echo
echo "The first codesign run may prompt for keychain access; choose Always Allow."
