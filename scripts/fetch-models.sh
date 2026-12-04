#!/usr/bin/env bash
# Downloads the Potion models compared in task 3 into models/ (git-ignored), pinned to a commit
# and checked by SHA-256, so a changed or tampered file stops the download instead of being used.
set -euo pipefail
cd "$(dirname "$0")/.."

fetch() { # <model> <revision> <file> <sha256>
  local out="models/$1/$3"
  mkdir -p "models/$1"
  if [[ -f $out ]] && echo "$4  $out" | shasum -a 256 -c --status; then
    return
  fi
  curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$out.part" \
    "https://huggingface.co/minishlab/$1/resolve/$2/$3"
  if ! echo "$4  $out.part" | shasum -a 256 -c --status; then
    rm -f "$out.part"
    echo "checksum mismatch: $out" >&2
    exit 1
  fi
  mv "$out.part" "$out"
}

base=bf8b056651a2c21b8d2565580b8569da283cab23
fetch potion-base-8M $base config.json 2a6ac0e9aaa356a68a5688070db78fc3a464fefe85d2f06a1905ce3718687553
fetch potion-base-8M $base tokenizer.json e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50
fetch potion-base-8M $base model.safetensors f65d0f325faadc1e121c319e2faa41170d3fa07d8c89abd48ca5358d9a223de2

retrieval=6fc8051fab2a1e0ee76689cf08c853792ac285e7
fetch potion-retrieval-32M $retrieval config.json 63c00d90824c832c04ec1d02b6a983fb90489bf049f29fbff15ba481b8a432ee
fetch potion-retrieval-32M $retrieval tokenizer.json 7d75cbc54318138807c401b0f0c9721117c628b39de8e8e0edb6cb17e0ee7d18
fetch potion-retrieval-32M $retrieval model.safetensors 07609e5bd33aad37900b3fd62f4ec96f6daec88ca4d46b9d8b928bfababf6ea0
