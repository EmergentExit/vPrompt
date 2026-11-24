#!/bin/bash
# Creates the fixed self-signed code-signing identity "vPrompt Dev" in the login
# keychain, so the app's signature (and therefore its macOS Accessibility /
# Microphone permissions) stays the same across rebuilds. Idempotent.
set -euo pipefail
umask 077

NAME="vPrompt Dev"
KC="$HOME/Library/Keychains/login.keychain-db"
BACKUP="$HOME/Documents/vPrompt-signing"
OPENSSL=/usr/bin/openssl

if security find-identity -v -p codesigning | grep -q "\"$NAME\""; then
  echo "vPrompt Dev signing identity already present / 签名证书已存在。"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/openssl.cnf" <<CNF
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
CNF

$OPENSSL req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -keyout "$TMP/key.pem" -out "$TMP/cert.pem" -config "$TMP/openssl.cnf" 2>/dev/null

PASS="$($OPENSSL rand -hex 24)"
mkdir -p "$BACKUP"; chmod 700 "$BACKUP"
printf '%s\n' "$PASS" > "$BACKUP/vPrompt-Dev.p12.password.txt"
chmod 600 "$BACKUP/vPrompt-Dev.p12.password.txt"

export P12PASS="$PASS"
# macOS security(1) cannot read modern PKCS12 ciphers; use the legacy ones.
if ! $OPENSSL pkcs12 -export -legacy -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
     -name "$NAME" -out "$BACKUP/vPrompt-Dev.p12" -passout env:P12PASS 2>/dev/null; then
  $OPENSSL pkcs12 -export -macalg sha1 -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES \
    -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
    -name "$NAME" -out "$BACKUP/vPrompt-Dev.p12" -passout env:P12PASS
fi
chmod 600 "$BACKUP/vPrompt-Dev.p12"

echo "Step 1/2: importing the key into your login keychain. If macOS asks for a password, it is your Mac login password."
echo "步骤 1/2：把密钥导入登录钥匙串。若弹出密码框，请输入你的 Mac 登录密码。"
security import "$BACKUP/vPrompt-Dev.p12" -k "$KC" -P "$PASS" -T /usr/bin/codesign

echo "Step 2/2: trusting the certificate for code signing. macOS will ask for your Mac login password (to change trust settings)."
echo "步骤 2/2：信任该证书用于代码签名。macOS 会要求输入你的 Mac 登录密码（用于修改信任设置）。"
security add-trusted-cert -p codeSign -k "$KC" "$TMP/cert.pem"

echo "Done / 完成。 Backup: $BACKUP (p12 + password file, mode 600)."
security find-identity -v -p codesigning | grep "\"$NAME\"" || true
