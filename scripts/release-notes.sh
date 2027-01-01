#!/usr/bin/env bash
# Ghi chú cho một bản phát hành: các thay đổi so với bản trước, rồi tới hướng dẫn cài đặt.
#
#   bash scripts/release-notes.sh [commit]    → in ra màn hình; TAG và GH_REPO lấy từ môi trường
set -euo pipefail
cd "$(dirname "$0")/.."

commit=${1:-HEAD}
# Bắt đầu từ commit cha để chạy lại một bản cũ vẫn so với đúng bản trước nó.
previous=$(git describe --tags --abbrev=0 --match 'v*' "$commit^" 2> /dev/null || true)

if [[ -n $previous ]]; then
  echo "## What's changed since $previous"
  echo
  # Tiêu đề commit, kèm các gạch đầu dòng trong phần mô tả.
  git log --no-merges --format='%x01%s (%h)%n%b' "$previous..$commit" \
    | sed -nE 's/ *\[(skip ci|ci skip)\]//; s/^- /  - /p; s/^\x01/- /p'
  if [[ -n ${GH_REPO:-} && -n ${TAG:-} ]]; then
    echo
    echo "[Compare the code](https://github.com/$GH_REPO/compare/$previous...$TAG)"
  fi
else
  echo "First release."
fi
echo
# Số đo chỉ đúng với bản vừa đo, nên bản nào sửa file này thì mới kèm vào.
if [[ -n $previous ]] && ! git diff --quiet "$previous" "$commit" -- .github/benchmark.md; then
  git show "$commit:.github/benchmark.md"
  echo
fi
cat .github/release-notes.md
