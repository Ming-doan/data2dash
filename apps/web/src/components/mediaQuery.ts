import { type Accessor, createSignal, onCleanup } from 'solid-js'

/** Whether the screen matches the query. True where the browser cannot say. */
export function createMediaQuery(query: string): Accessor<boolean> {
  const media = window.matchMedia?.(query)
  const [matches, setMatches] = createSignal(media?.matches ?? true)
  if (media) {
    const update = () => setMatches(media.matches)
    media.addEventListener('change', update)
    onCleanup(() => media.removeEventListener('change', update))
  }
  return matches
}
