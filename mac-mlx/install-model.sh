#!/bin/bash
set -euo pipefail
manifest="$(cd "$(dirname "$0")" && pwd)/snapshot.sha256"
folder="$HOME/Library/Application Support/Plugable Chat/Models"
target="$folder/Qwen3.5-4B-4bit"
mkdir -p "$folder"
if [[ -e "$target" ]]; then
    cd "$target"
    shasum -a 256 -c "$manifest"
    exit
fi
stage=$(mktemp -d "$folder/.qwen.XXXXXXXX")
while read -r digest file; do
    if [[ $# == 1 ]]; then
        cp "$1/$file" "$stage/$file"
    else
        curl --silent --show-error --fail --location --proto '=https' --retry 2 --max-time 1800 \
          "https://huggingface.co/mlx-community/Qwen3.5-4B-4bit/resolve/0e7ffd5c629ef7719d4cbc04069232580bfa9d9c/$file" -o "$stage/$file"
    fi
done < "$manifest"
(cd "$stage" && shasum -a 256 -c "$manifest")
mv "$stage" "$target"
