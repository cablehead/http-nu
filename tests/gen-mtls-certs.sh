#!/usr/bin/env bash
# Regenerates the mutual TLS test fixtures in this directory, used by the
# client certificate tests in server_test.rs:
#
#   mtls-ca.pem       a certificate authority, passed to --tls-client-ca, and
#                     trusted by the tests' client for the server's certificate
#   mtls-server.pem   localhost's certificate and key, signed by mtls-ca.pem,
#                     passed to --tls
#   mtls-alice.pem    a client certificate and key signed by mtls-ca.pem
#   mtls-mallory.pem  a client certificate and key signed by another authority,
#                     which is thrown away
#
# Run it from the repo root whenever they expire (openssl x509 -in
# tests/mtls-alice.pem -noout -dates):
#
#   ./tests/gen-mtls-certs.sh

set -euo pipefail
cd "$(dirname "$0")"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

key() { openssl ecparam -name prime256v1 -genkey -noout -out "$1"; }

# authority <name> <subject>: a self-signed CA certificate and its key in $tmp
authority() {
    key "$tmp/$1.key"
    printf '%s\n' "basicConstraints=critical,CA:TRUE" "keyUsage=critical,keyCertSign,cRLSign" > "$tmp/ca.ext"
    openssl req -new -key "$tmp/$1.key" -subj "$2" -out "$tmp/$1.csr"
    openssl x509 -req -in "$tmp/$1.csr" -signkey "$tmp/$1.key" -days 36500 -sha256 \
        -set_serial "0x$(openssl rand -hex 8)" -extfile "$tmp/ca.ext" -out "$tmp/$1.pem"
}

# leaf <ca> <subject> <extensions> <out>: a certificate signed by <ca>, then its key, in <out>
leaf() {
    key "$tmp/leaf.key"
    printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" $3 > "$tmp/leaf.ext"
    openssl req -new -key "$tmp/leaf.key" -subj "$2" -out "$tmp/leaf.csr"
    openssl x509 -req -in "$tmp/leaf.csr" -CA "$tmp/$1.pem" -CAkey "$tmp/$1.key" -days 36500 -sha256 \
        -set_serial "0x$(openssl rand -hex 8)" -extfile "$tmp/leaf.ext" -out "$tmp/leaf.pem"
    cat "$tmp/leaf.pem" "$tmp/leaf.key" > "$4"
}

authority ca "/O=http-nu tests/CN=Test CA"
authority other "/O=Somewhere Else/CN=Other CA"
cp "$tmp/ca.pem" mtls-ca.pem

leaf ca "/CN=localhost" "extendedKeyUsage=serverAuth subjectAltName=DNS:localhost,IP:127.0.0.1" mtls-server.pem
leaf ca "/O=http-nu tests/CN=alice" "extendedKeyUsage=clientAuth" mtls-alice.pem
leaf other "/O=Somewhere Else/CN=mallory" "extendedKeyUsage=clientAuth" mtls-mallory.pem

echo "Regenerated mtls-ca.pem, mtls-server.pem, mtls-alice.pem, mtls-mallory.pem"
openssl x509 -in mtls-alice.pem -noout -dates
