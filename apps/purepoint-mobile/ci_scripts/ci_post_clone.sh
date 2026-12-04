#!/bin/bash
set -euo pipefail

cd "${CI_PRIMARY_REPOSITORY_PATH:?Xcode Cloud checkout path is required}"

bash .github/scripts/checkout-tree-sitter.sh
bash .github/scripts/prepare-tree-sitter-packages.sh
