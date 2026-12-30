import { createMemo, createSignal, onCleanup } from 'solid-js'

const VIRTUALIZE_THRESHOLD = 50
const ESTIMATED_HEIGHT_PX = 160
const OVERSCAN_COUNT = 8
const AT_END_PX = 40

/**
 * Mounts only the turns near the visible part of the list, using the measured height of every turn
 * that was mounted before. The list stays at its end until the user scrolls up.
 */
export function createVirtualTurns<T extends { id: string }>(items: () => T[]) {
  const heights = new Map<string, number>()
  const [measured, setMeasured] = createSignal(0)
  const [scrollTop, setScrollTop] = createSignal(0)
  const [viewport, setViewport] = createSignal(640)
  const [atEnd, setAtEnd] = createSignal(true)

  let list: HTMLElement | undefined
  let following = true
  let lastTop = 0

  const pin = () => {
    if (following && list) list.scrollTop = list.scrollHeight
  }

  const observer =
    typeof ResizeObserver === 'undefined'
      ? undefined
      : new ResizeObserver((entries) => {
          let changed = false
          for (const { target } of entries) {
            const element = target as HTMLElement
            if (element === list && element.clientHeight > 0) setViewport(element.clientHeight)
            const id = element.dataset.turnRow
            const height = element.offsetHeight
            if (id && height > 0 && heights.get(id) !== height) {
              heights.set(id, height)
              changed = true
            }
          }
          if (changed) setMeasured((n) => n + 1)
          pin()
        })
  onCleanup(() => observer?.disconnect())

  const range = createMemo(() => {
    measured()
    const all = items()
    const total = all.length
    if (total <= VIRTUALIZE_THRESHOLD) return { start: 0, end: total, before: 0, after: 0 }

    const height = (index: number) => heights.get(all[index]!.id) ?? ESTIMATED_HEIGHT_PX
    const sum = (from: number, to: number) => {
      let px = 0
      for (let i = from; i < to; i++) px += height(i)
      return px
    }

    let first = 0
    let last = total
    if (atEnd()) {
      first = total
      for (let px = 0; first > 0 && px < viewport(); px += height(first)) first--
    } else {
      let px = 0
      while (first < total - 1 && px + height(first) <= scrollTop()) px += height(first++)
      for (last = first; last < total && px < scrollTop() + viewport(); last++) px += height(last)
    }

    const start = Math.max(0, first - OVERSCAN_COUNT)
    const end = Math.min(total, last + OVERSCAN_COUNT)
    return { start, end, before: sum(0, start), after: sum(end, total) }
  })

  return {
    range,
    visible: createMemo(() => items().slice(range().start, range().end)),
    /** Watches the list, its content and every turn row for size changes. */
    observe: (element: HTMLElement) => {
      observer?.observe(element)
    },
    attachList: (element: HTMLElement) => {
      list = element
      observer?.observe(element)
    },
    onScroll: () => {
      if (!list) return
      const top = list.scrollTop
      if (list.scrollHeight - top - list.clientHeight < AT_END_PX) following = true
      else if (top < lastTop) following = false
      lastTop = top
      setAtEnd(following)
      setScrollTop(top)
      if (list.clientHeight > 0) setViewport(list.clientHeight)
    },
    follow: () => {
      following = true
      setAtEnd(true)
      pin()
    },
  }
}
