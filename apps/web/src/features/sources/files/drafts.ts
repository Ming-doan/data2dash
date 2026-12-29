import type { ColumnType, ReadOptions, SheetHead, TableChoice, TablePreview } from '../api'

/** A table as the user is changing it. Numbers are kept as typed. */
export interface Draft {
  id: number
  included: boolean
  name: string
  sheet: string | null
  firstRow: string
  lastRow: string
  firstColumn: string
  lastColumn: string
  /** Empty when the table has no row with names. */
  headerRow: string
  /** Only the types that the user chose. */
  types: ReadonlyMap<number, ColumnType>
  /** What the last read found. Nothing for a table that was not read yet. */
  found: TablePreview | undefined
}

export function draftOf(id: number, table: TablePreview, before?: Draft): Draft {
  return {
    id,
    included: true,
    name: table.name,
    sheet: table.sheet ?? null,
    firstRow: String(table.range.first_row),
    lastRow: String(table.range.last_row),
    firstColumn: String(table.range.first_column),
    lastColumn: String(table.range.last_column),
    headerRow: table.header_row == null ? '' : String(table.header_row),
    types: before?.types ?? new Map(),
    found: table,
  }
}

/** A table that the user adds for a sheet where none was found: all of the sheet. */
export function sheetDraft(id: number, sheet: SheetHead, fallback: string): Draft {
  return {
    id,
    included: true,
    name: sheet.name ?? fallback,
    sheet: sheet.name ?? null,
    firstRow: '1',
    lastRow: String(Math.max(1, sheet.rows)),
    firstColumn: '1',
    lastColumn: String(Math.max(1, sheet.columns)),
    headerRow: '1',
    types: new Map(),
    found: undefined,
  }
}

function positive(text: string): number | undefined {
  return /^\d{1,9}$/.test(text.trim()) && Number(text) >= 1 ? Number(text) : undefined
}

export function rangeOf(draft: Draft) {
  const first_row = positive(draft.firstRow)
  const last_row = positive(draft.lastRow)
  const first_column = positive(draft.firstColumn)
  const last_column = positive(draft.lastColumn)
  if (!first_row || !last_row || !first_column || !last_column) return undefined
  if (first_row > last_row || first_column > last_column) return undefined
  return { first_row, last_row, first_column, last_column }
}

export function headerAllowed(draft: Draft): boolean {
  if (draft.headerRow.trim() === '') return true
  const row = positive(draft.headerRow)
  const range = rangeOf(draft)
  return row !== undefined && (!range || (row >= range.first_row && row <= range.last_row))
}

export function draftsAllowed(drafts: readonly Draft[]): boolean {
  const used = drafts.filter((draft) => draft.included)
  const names = new Set(used.map((draft) => draft.name.trim().toLowerCase()))
  return (
    used.length > 0 &&
    names.size === used.length &&
    used.every((draft) => draft.name.trim() !== '' && rangeOf(draft) && headerAllowed(draft))
  )
}

/** What the runner is asked to read: the chosen tables, as the user wants them. */
export function optionsOf(
  delimiter: string | null | undefined,
  encoding: ReadOptions['encoding'],
  drafts: readonly Draft[],
): ReadOptions {
  const tables: TableChoice[] = drafts.flatMap((draft) => {
    const range = rangeOf(draft)
    if (!draft.included || !range) return []
    return [
      {
        name: draft.name.trim(),
        sheet: draft.sheet,
        range,
        header_row: draft.headerRow.trim() === '' ? null : Number(draft.headerRow),
        columns: [...draft.types]
          .filter(([column]) => column >= range.first_column && column <= range.last_column)
          .map(([column, type]) => ({ column, type })),
      },
    ]
  })
  return { delimiter: delimiter ?? null, encoding: encoding ?? null, tables }
}

/** `A`, `B`, ..., `Z`, `AA`: the name of a column of a sheet. */
export function columnLetter(column: number): string {
  let left = column
  let letters = ''
  while (left > 0) {
    letters = String.fromCharCode(65 + ((left - 1) % 26)) + letters
    left = Math.floor((left - 1) / 26)
  }
  return letters
}
