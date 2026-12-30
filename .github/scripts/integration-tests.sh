#!/usr/bin/env bash
set -euo pipefail

# The integration test groups of CI. Each entry is "<group>:<test_target>".
# ci.yml makes one job for each group.
INTEGRATION_GROUPS=(
  "docker-isolation:docker_isolation"
  "native-systemd:native_systemd_isolation"
  "databases:postgres_connector"
  "databases:mysql_connector"
  "databases:postgres_paging"
  "databases:mysql_paging"
  "databases:readonly_db"
  "databases:params_db"
  "server-runner:runner_container"
  "server-runner:runner_install_docker"
  "server-runner:runner_network"
  "ai-program:claude_program"
)

# Prints the names of the ignored tests of one target and fails when it has none.
# `--workspace`, here and in `run_group`, so that cargo picks the same features as the unit test
# job and can use its cache.
list_target() {
  local test_name="$1" listed
  listed=$(cargo test --workspace --locked --test "$test_name" -- --ignored --list |
    sed -n 's/: test$//p')
  if [ -z "$listed" ]; then
    echo "Error: the test target ${test_name} has no #[ignore] test." >&2
    return 1
  fi
  printf '%s\n' "$listed"
}

list_groups() {
  printf '%s\n' "${INTEGRATION_GROUPS[@]%%:*}" | awk '!seen[$0]++' | jq -Rnc '[inputs]'
}

run_group() {
  local target_group="$1"
  local found=0
  local entry group test_name

  for entry in "${INTEGRATION_GROUPS[@]}"; do
    IFS=: read -r group test_name <<< "$entry"
    if [ "$group" = "$target_group" ]; then
      found=1
      echo "::group::${test_name}"
      list_target "$test_name"
      cargo test --workspace --locked --test "$test_name" -- --ignored
      echo "::endgroup::"
    fi
  done

  if [ "$found" -eq 0 ]; then
    echo "Unknown integration test group: ${target_group}" >&2
    exit 1
  fi
}

check_coverage() {
  local tmp_all tmp_covered entry group test_name
  tmp_all=$(mktemp)
  tmp_covered=$(mktemp)
  trap 'rm -f "$tmp_all" "$tmp_covered"' RETURN

  cargo test --workspace --locked -- --ignored --list |
    sed -n 's/: test$//p' | LC_ALL=C sort > "$tmp_all"

  for entry in "${INTEGRATION_GROUPS[@]}"; do
    IFS=: read -r group test_name <<< "$entry"
    list_target "$test_name" >> "$tmp_covered"
  done

  LC_ALL=C sort -o "$tmp_covered" "$tmp_covered"

  if ! diff -u "$tmp_all" "$tmp_covered"; then
    echo "Error: #[ignore] tests in workspace do not match CI integration test groups in .github/scripts/integration-tests.sh." >&2
    echo "Add any new integration test target to INTEGRATION_GROUPS." >&2
    exit 1
  fi

  local count
  count=$(wc -l < "$tmp_all" | tr -d ' ')
  echo "Verified ${count} #[ignore] tests are covered by CI integration test groups."
}

case "${1:-}" in
  list)
    list_groups
    ;;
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
    echo "Usage: $0 {list|run <group>|check}" >&2
    exit 1
    ;;
esac
