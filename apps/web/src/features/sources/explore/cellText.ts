export type CellShape =
  | { kind: 'null' }
  | { kind: 'empty' }
  /** The number of bytes that are here. */
  | { kind: 'binary'; bytes: number }
  | { kind: 'text'; text: string }

/** What a copy of the cell holds. Binary values are base64, as they arrive. */
export function copyText(value: unknown): string {
  if (value === null || value === undefined) return ''
  return typeof value === 'object' ? JSON.stringify(value) : String(value)
}

function base64Bytes(text: string): number {
  const padding = text.endsWith('==') ? 2 : text.endsWith('=') ? 1 : 0
  return Math.floor((text.length * 3) / 4) - padding
}

export function cellShape(value: unknown, type: string): CellShape {
  if (value === null || value === undefined) return { kind: 'null' }
  if (value === '') return { kind: 'empty' }
  if (type === 'binary' && typeof value === 'string') {
    return { kind: 'binary', bytes: base64Bytes(value) }
  }
  return { kind: 'text', text: copyText(value) }
}

export function isNumberType(type: string): boolean {
  return type === 'int64' || type === 'uint64' || type === 'float64' || type === 'decimal'
}
