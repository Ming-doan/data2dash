/** Lets a spec change the data of a fixture without moving the focus. */
export function expose(controls: Record<string, () => void>): void {
  Object.assign(window, { fixture: controls })
}
