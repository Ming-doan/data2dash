/** The rows, columns or nodes to render: from `start` up to, but not including, `end`. */
export interface IndexRange {
  start: number
  end: number
}

/** The range clamped to the list. Without a range, the whole list. */
export function clampRange(length: number, range: IndexRange | undefined): IndexRange {
  if (!range) return { start: 0, end: length }
  const start = Math.min(Math.max(range.start, 0), length)
  return { start, end: Math.min(Math.max(range.end, start), length) }
}
