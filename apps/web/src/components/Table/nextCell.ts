export interface CellPosition {
  row: number
  column: number
}

const PAGE_ROWS = 10

/** The cell that a key moves to, in a grid of `rows` by `columns`. */
export function nextCell(
  key: string,
  command: boolean,
  { row, column }: CellPosition,
  rows: number,
  columns: number,
): CellPosition | undefined {
  const at = (nextRow: number, nextColumn: number): CellPosition => ({
    row: Math.min(Math.max(nextRow, 0), rows - 1),
    column: Math.min(Math.max(nextColumn, 0), columns - 1),
  })
  switch (key) {
    case 'ArrowUp':
      return at(row - 1, column)
    case 'ArrowDown':
      return at(row + 1, column)
    case 'ArrowLeft':
      return at(row, column - 1)
    case 'ArrowRight':
      return at(row, column + 1)
    case 'PageUp':
      return at(row - PAGE_ROWS, column)
    case 'PageDown':
      return at(row + PAGE_ROWS, column)
    case 'Home':
      return at(command ? 0 : row, 0)
    case 'End':
      return at(command ? rows - 1 : row, columns - 1)
    default:
      return undefined
  }
}
