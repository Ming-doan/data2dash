#!/usr/bin/env bash
set -euo pipefail

# Rebuilds the pinned ESM bundles for the Deno script sandbox, regenerates
# import_map.json from Deno's node:module builtinModules list, verifies zero
# node:* imports and zero WebAssembly references, and writes checksums.sha256.
#
# Usage:
#   ./build.sh           # rebuild bundles, import_map.json, and checksums.sha256
#   ./build.sh --check   # verify committed bundles match checksums.sha256

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
sandbox_dir="$(cd "${script_dir}/.." && pwd)"
repo_root="$(cd "${sandbox_dir}/../../.." && pwd)"

if [[ -n "${D2D_DENO_BIN:-}" ]]; then
  deno_bin="${D2D_DENO_BIN}"
elif [[ -x "${repo_root}/target/test-programs/deno-2.9.10/deno" ]]; then
  deno_bin="${repo_root}/target/test-programs/deno-2.9.10/deno"
elif command -v deno >/dev/null 2>&1; then
  deno_bin="$(command -v deno)"
else
  echo "error: deno binary not found; set D2D_DENO_BIN or install deno 2.9.10" >&2
  exit 1
fi

if [[ "${1:-}" == "--check" ]]; then
  (cd "${script_dir}" && sha256sum -c checksums.sha256)
  "${deno_bin}" check --no-config --no-lock --import-map="${sandbox_dir}/import_map.json" "${sandbox_dir}/harness.ts"
  "${deno_bin}" check --no-config --no-lock "${sandbox_dir}/types/ctx.d.ts"
  exit 0
fi

# Pinned library versions (all MIT or ISC, Apache-2.0 compatible).
html_spec="npm:node-html-parser@9.0.23"
csv_spec="jsr:@std/csv@1.0.6"
date_spec="npm:date-fns@4.4.0"
stats_spec="npm:simple-statistics@8.0.0"

tmp_dir="$(mktemp -d)"
trap 'rm -rf "${tmp_dir}"' EXIT

build_bundle() {
  local name="$1"
  local spec="$2"
  local entry="${tmp_dir}/entry_${name}.ts"
  local out="${script_dir}/lib_${name}.mjs"

  printf 'export * from "%s";\n' "${spec}" > "${entry}"
  "${deno_bin}" bundle \
    --no-config \
    --no-lock \
    --packages bundle \
    --platform browser \
    --minify \
    --output "${out}" \
    "${entry}"

  if grep -qE 'from\s*["'\'']node:|require\(["'\'']node:' "${out}"; then
    echo "error: ${out} contains a node: import" >&2
    exit 1
  fi
  if grep -q 'WebAssembly\.' "${out}"; then
    echo "error: ${out} references WebAssembly" >&2
    exit 1
  fi
}

build_bundle "html" "${html_spec}"
build_bundle "csv" "${csv_spec}"
build_bundle "date" "${date_spec}"
build_bundle "stats" "${stats_spec}"

# Regenerate import_map.json blocking every Node built-in module in this Deno binary
# (both public builtinModules and internal node:* / ext:deno_node modules).
"${deno_bin}" eval --no-config --no-lock --allow-read="${deno_bin}","${sandbox_dir}" --allow-write="${sandbox_dir}" '
import { builtinModules } from "node:module";

const imports: Record<string, string> = {
  html: "./libs/lib_html.mjs",
  csv: "./libs/lib_csv.mjs",
  date: "./libs/lib_date.mjs",
  stats: "./libs/lib_stats.mjs",
};

const names = new Set<string>();
for (const mod of builtinModules) {
  names.add(mod.startsWith("node:") ? mod.slice(5) : mod);
}

const bin = await Deno.readFile(Deno.args[0]);
const ascii = new TextDecoder("latin1").decode(bin);

for (const match of ascii.matchAll(/node:(_?[a-z][a-z0-9_]*(?:\/[a-z][a-z0-9_]*)?)/g)) {
  let name = match[1];
  for (const glued of ["import", "node"]) {
    if (name.endsWith(glued) && name.length > glued.length + 1 && !name.endsWith("/" + glued)) {
      name = name.slice(0, -glued.length);
    }
  }
  if (!name.endsWith("/")) {
    names.add(name);
  }
}

for (const match of ascii.matchAll(/ext:deno_node\/([a-z0-9_/-]+)\.(?:ts|js|mjs)/g)) {
  const name = match[1];
  if (
    !name.startsWith("internal/") &&
    !name.startsWith("internal_binding/") &&
    !name.startsWith("deps/") &&
    !name.startsWith("_fs/") &&
    !name.startsWith("_process/") &&
    !name.startsWith("_util/") &&
    !name.startsWith("0")
  ) {
    names.add(name);
  }
}

for (const bare of [...names].sort()) {
  imports["node:" + bare] = "./blocked.js";
  imports[bare] = "./blocked.js";
}

await Deno.writeTextFile(
  Deno.args[1],
  JSON.stringify({ imports }, null, 2) + "\n",
);
' "${deno_bin}" "${sandbox_dir}/import_map.json"

(
  cd "${script_dir}"
  sha256sum lib_html.mjs lib_csv.mjs lib_date.mjs lib_stats.mjs > checksums.sha256
)

echo "Built sandbox bundles:"
ls -lh "${script_dir}"/lib_*.mjs
cat "${script_dir}/checksums.sha256"
