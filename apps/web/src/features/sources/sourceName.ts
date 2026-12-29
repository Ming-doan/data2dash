export const MAX_SOURCE_NAME = 80

/** A name that no source of the project has: `name`, then `name 2`, `name 3` and so on. */
export function freeName(name: string, taken: readonly string[]): string {
  const used = new Set(taken.map((other) => other.toLowerCase()))
  const base = [...name.trim()].slice(0, MAX_SOURCE_NAME - 4).join('')
  let candidate = base
  for (let number = 2; used.has(candidate.toLowerCase()); number += 1) {
    candidate = `${base} ${number}`
  }
  return candidate
}
