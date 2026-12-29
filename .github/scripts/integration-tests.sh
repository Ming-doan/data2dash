#!/usr/bin/env bash
set -euo pipefail

# Single source of truth for CI integration test groups.
# Each entry is "<group>:<package>:<test_target>".
INTEGRATION_GROUPS=(
  "docker-isolation:data2dash-runner:docker_isolation"
  "databases:data2dash-runner:postgres_connector"
  "databases:data2dash-runner:mysql_connector"
  "databases:data2dash-sqlguard:readonly_db"
  "server-runner:data2dash-server:runner_container"
  "server-runner:data2dash-server:runner_install_docker"
  "server-runner:data2dash-server:runner_network"
  "ai-program:data2dash-runner:claude_program"
)

run_group() {
  local target_group="$1"
  local found=0
  local entry group pkg test_name

  for entry in "${INTEGRATION_GROUPS[@]}"; do
    IFS=: read -r group pkg test_name <<< "$entry"
    if [ "$group" = "$target_group" ]; then
      found=1
      echo "::group::cargo test -p ${pkg} --test ${test_name} -- --ignored"
      cargo test --locked -p "$pkg" --test "$test_name" -- --ignored
      echo "::endgroup::"
    fi
  done

  if [ "$found" -eq 0 ]; then
    echo "Unknown integration test group: ${target_group}" >&2
    exit 1
  fi
}

list_ignored() {
  grep ': test$' | sed 's/: test$//' | LC_ALL=C sort
}

check_coverage() {
  local tmp_all tmp_covered entry group pkg test_name
  tmp_all=$(mktemp)
  tmp_covered=$(mktemp)
  trap 'rm -f "$tmp_all" "$tmp_covered"' RETURN

  cargo test --workspace --locked -- --ignored --list | list_ignored > "$tmp_all"

  for entry in "${INTEGRATION_GROUPS[@]}"; do
    IFS=: read -r group pkg test_name <<< "$entry"
    cargo test --locked -p "$pkg" --test "$test_name" -- --ignored --list | list_ignored >> "$tmp_covered"
  done

  LC_ALL=C sort -o "$tmp_covered" "$tmp_covered"

  if ! diff -u "$tmp_all" "$tmp_covered"; then
    echo "Error: #[ignore] tests in workspace do not match CI integration test groups in .github/scripts/integration-tests.sh." >&2
    echo "Add any new integration test target to INTEGRATION_GROUPS and, if needed, a new matrix group in .github/workflows/ci.yml." >&2
    exit 1
  fi

  local count
  count=$(wc -l < "$tmp_all" | tr -d ' ')
  echo "Verified ${count} #[ignore] tests are covered by CI integration test groups."
}

case "${1:-}" in
  run)
    if [ "$#" -ne 2 ]; then
      echo "Usage: $0 run <group>" >&2
      exit 1
    fi
    run_group "$2"
    ;;
  check)
    if [ "$#" -ne 1 ]; then
      echo "Usage: $0 check" >&2
      exit 1
    fi
    check_coverage
    ;;
  *)
    echo "Usage: $0 {run <group>|check}" >&2
    exit 1
    ;;
esac
