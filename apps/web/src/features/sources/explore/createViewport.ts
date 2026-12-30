import { createMemo, createSignal, onCleanup } from 'solid-js'
import type { IndexRange } from '../../../components'

/** Used until the element has a size, so that the first paint is not the whole list. */
const FALLBACK_PX = 800

/** The scroll position and size of a scrolling element. */
export function createViewport() {
  const [view, setView] = createSignal({ top: 0, left: 0, width: 0, height: 0 })
  let element: HTMLElement | undefined
  let observer: ResizeObserver | undefined

  const read = () => {
    if (!element) return
    const { scrollTop, scrollLeft, clientWidth, clientHeight } = element
    setView({ top: scrollTop, left: scrollLeft, width: clientWidth, height: clientHeight })
  }
  const forget = () => {
    element?.removeEventListener('scroll', read)
    observer?.disconnect()
  }
  onCleanup(forget)

  const ref = (next: HTMLElement) => {
    forget()
    element = next
    next.addEventListener('scroll', read, { passive: true })
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(read)
      observer.observe(next)
    }
    queueMicrotask(read)
  }

  return { view, ref, element: () => element }
}

/** The items in view, with a few more on each side. It changes only when the items change. */
export function createRange(options: {
  offset: () => number
  size: () => number
  itemSize: number
  count: () => number
  overscan: number
}) {
  return createMemo<IndexRange>(
    () => {
      const { itemSize, overscan } = options
      const count = options.count()
      const offset = options.offset()
      const end = Math.ceil((offset + (options.size() || FALLBACK_PX)) / itemSize) + overscan
      const start = Math.floor(offset / itemSize) - overscan
      return {
        start: Math.min(Math.max(start, 0), Math.max(count - 1, 0)),
        end: Math.min(end, count),
      }
    },
    { equals: (a, b) => a.start === b.start && a.end === b.end },
  )
}

/** Scrolls as little as needed to bring `start` to `start + length` into the visible part. */
export function scrolledTo(current: number, visible: number, start: number, length: number) {
  if (start < current) return start
  if (start + length > current + visible) return start + length - visible
  return current
}
