#!/usr/bin/env bash
# Ký các bộ cài và ghi latest.json để app đang chạy ở máy người dùng biết có bản mới.
#
#   VERSION=0.1.5 TAG=v0.1.5 GH_REPO=chu/repo bash scripts/update-manifest.sh <thư mục chứa bộ cài> > latest.json
#
# Khoá riêng lấy từ biến môi trường TAURI_SIGNING_PRIVATE_KEY; khoá công khai nằm trong tauri.conf.json.
set -euo pipefail
cd "$(dirname "$0")/.."
dist=$1

if [[ -z ${TAURI_SIGNING_PRIVATE_KEY:-} ]]; then
  echo "::error::Chưa có secret TAURI_SIGNING_PRIVATE_KEY nên không ký được bản cập nhật" >&2
  exit 1
fi
# Khoá không đặt mật khẩu thì vẫn phải có biến này, nếu không lệnh ký sẽ dừng lại để hỏi.
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}

# Mã khoá nằm ở byte 3–10 trong dòng thứ hai của cả khoá công khai lẫn chữ ký.
key_id() { base64 -d | sed -n 2p | base64 -d | head -c 10 | tail -c 8 | od -An -tx1 | tr -d ' \n'; }
expected=$(jq -r .plugins.updater.pubkey src-tauri/tauri.conf.json | key_id)

platforms='{}'
add() { # <đuôi file> <tên nền tảng>...
  local file name signature target
  file=$(find "$dist" -type f -name "*$1")
  [[ -f $file ]] || { echo "::error::Cần đúng một file $1 trong $dist" >&2; exit 1; }
  shift
  # Số phiên bản nằm trong chữ ký: không ai lấy bộ cài cũ rồi báo là bản mới được.
  npx tauri signer sign --app-version "$VERSION" "$file" >&2
  signature=$(cat "$file.sig")
  # Ký bằng khoá khác thì mọi máy đều từ chối cập nhật, nên phải dừng ngay từ đây.
  if [[ $(key_id <<< "$signature") != "$expected" ]]; then
    echo "::error::TAURI_SIGNING_PRIVATE_KEY không khớp với pubkey trong src-tauri/tauri.conf.json" >&2
    exit 1
  fi
  name=$(basename "$file")
  for target in "$@"; do
    platforms=$(jq --arg target "$target" --arg signature "$signature" \
      --arg url "https://github.com/$GH_REPO/releases/download/$TAG/$name" \
      '.[$target] = {url: $url, signature: $signature}' <<< "$platforms")
  done
}
# Cài bằng bản nào thì cập nhật bằng đúng bản đó.
add .exe windows-x86_64-nsis windows-x86_64
add .msi windows-x86_64-msi

notes=$(bash scripts/release-notes.sh "${GITHUB_SHA:-HEAD}" | grep '^- .* ([0-9a-f]\{7,\})$' || true)
jq -n --arg version "$VERSION" --arg notes "$notes" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --argjson platforms "$platforms" '{version: $version, notes: $notes, pub_date: $date, platforms: $platforms}'
