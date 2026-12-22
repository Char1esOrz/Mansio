#!/bin/sh
# Creates a self-signed certificate that signs Mansio builds on this Mac.
#
# macOS remembers permissions, such as access to the Documents folder, for a signature. An
# ad-hoc signature changes with every build, so macOS asks again after each one. A build
# signed with the same certificate keeps its permissions.
#
# The certificate and its key go into your login keychain, where codesign may use them.
# Nothing is marked as trusted, and nobody else's Mac accepts the certificate.
# To remove it: Keychain Access → login → My Certificates → "Mansio Local Signing".
set -eu
name="Mansio Local Signing"
if security find-certificate -c "$name" >/dev/null 2>&1; then
  echo "\"$name\" already exists."
  exit 0
fi
umask 077
directory=$(mktemp -d)
trap 'rm -rf "$directory"' EXIT
cat > "$directory/config" <<CONFIG
[req]
distinguished_name = subject
x509_extensions = extensions
prompt = no
[subject]
CN = $name
[extensions]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CONFIG
# The system's own openssl: the keychain cannot read what newer versions export.
openssl=/usr/bin/openssl
"$openssl" req -x509 -newkey rsa:2048 -sha256 -nodes -days 3650 \
  -config "$directory/config" -keyout "$directory/key" -out "$directory/certificate" 2>/dev/null
password=$("$openssl" rand -hex 16)
"$openssl" pkcs12 -export -name "$name" -inkey "$directory/key" -in "$directory/certificate" \
  -out "$directory/identity.p12" -passout "pass:$password"
security import "$directory/identity.p12" -k "$HOME/Library/Keychains/login.keychain-db" \
  -P "$password" -T /usr/bin/codesign >/dev/null
echo "Created \"$name\". scripts/bundle.sh uses it from now on."
echo "macOS may ask once whether codesign may use the key: choose Always Allow."
