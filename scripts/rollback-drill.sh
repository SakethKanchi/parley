#!/usr/bin/env bash
set -euo pipefail

if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted ]]; then
  echo 'The rollback drill requires a GitHub-hosted Actions runner.' >&2
  exit 1
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."

has_node_image() {
  git show "$1:Dockerfile" 2>/dev/null | grep -Fx 'CMD ["node", "src/index.js"]' >/dev/null
}

node_commit=
if [[ -n ${NODE_REF:-} ]]; then
  node_commit=$(git rev-parse --verify --quiet --end-of-options "$NODE_REF^{commit}" ||
    git rev-parse --verify --end-of-options "refs/remotes/origin/$NODE_REF^{commit}")
else
  while IFS= read -r candidate; do
    if has_node_image "$candidate"; then
      node_commit=$candidate
      break
    fi
  done < <(git rev-list --first-parent refs/remotes/origin/rust-rewrite)
fi
if [[ -z $node_commit ]] || ! has_node_image "$node_commit"; then
  echo 'No Node Dockerfile found. Set node_ref to the last Node commit or release tag.' >&2
  exit 1
fi

export PARLEY_DRILL_IMAGE=parley-drill-node:ci
rust_image=parley-drill-rust:ci
echo "Building Node from $node_commit and Rust from $(git rev-parse HEAD)"
git archive "$node_commit" | docker build --tag "$PARLEY_DRILL_IMAGE" -
git archive HEAD | docker build --tag "$rust_image" -

compose=(docker compose --env-file /dev/null -p parley-drill -f e2e/rollback-drill/compose.yml)
cleanup() {
  local status=$?
  if ((status != 0)); then
    "${compose[@]}" logs --no-color || true
  fi
  "${compose[@]}" down --volumes
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

node e2e/rollback-drill/drill.mjs run "$rust_image" "${compose[@]}"
