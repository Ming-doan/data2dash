import { For } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import type { SheetHead } from '../api'
import { columnLetter, type Draft, rangeOf } from './drafts'

/** The top left corner of the sheet, with the cells of the table and its row of names marked. */
export function LayoutGrid(props: { sheet: SheetHead; draft: Draft }) {
  const { t } = useI18n()
  const width = () => Math.max(0, ...props.sheet.head.map((row) => row.length))
  const columns = () => Array.from({ length: width() }, (_, index) => index + 1)

  const tone = (row: number, column: number) => {
    const range = rangeOf(props.draft)
    const inside =
      range &&
      row >= range.first_row &&
      row <= range.last_row &&
      column >= range.first_column &&
      column <= range.last_column
    if (!inside) return 'text-text-muted'
    return Number(props.draft.headerRow) === row
      ? 'bg-accent text-accent-text font-semibold'
      : 'bg-surface-active text-text'
  }

  const caption = () => {
    const range = rangeOf(props.draft)
    if (!range) return t('sources.files.rangeInvalid')
    const params = {
      firstRow: String(range.first_row),
      lastRow: String(range.last_row),
      firstColumn: columnLetter(range.first_column),
      lastColumn: columnLetter(range.last_column),
      header: props.draft.headerRow,
    }
    return props.draft.headerRow.trim() === ''
      ? t('sources.files.layoutNoHeader', params)
      : t('sources.files.layout', params)
  }

  return (
    <section
      class="max-h-72 w-full overflow-auto rounded-sm border border-border"
      // Focus lets the keyboard scroll a wide sheet.
      // biome-ignore lint/a11y/noNoninteractiveTabindex: a region that scrolls needs it.
      tabindex={0}
      aria-label={t('sources.files.layoutLabel', { name: props.draft.name })}
    >
      <table class="border-collapse font-mono text-xs" data-testid="layout-grid">
        <caption class="px-2 py-1 text-left font-sans text-xs text-text-muted">{caption()}</caption>
        <thead>
          <tr>
            <th class="border border-border bg-surface px-2 py-1" scope="col">
              <span class="sr-only">{t('sources.files.rowNumber')}</span>
            </th>
            <For each={columns()}>
              {(column) => (
                <th class="border border-border bg-surface px-2 py-1 font-semibold" scope="col">
                  {columnLetter(column)}
                </th>
              )}
            </For>
          </tr>
        </thead>
        <tbody>
          <For each={props.sheet.head}>
            {(cells, index) => (
              <tr>
                <th class="border border-border bg-surface px-2 py-1 font-semibold" scope="row">
                  {index() + 1}
                </th>
                <For each={columns()}>
                  {(column) => (
                    <td
                      class={[
                        'max-w-40 truncate border border-border px-2 py-1',
                        tone(index() + 1, column),
                      ]}
                    >
                      {cells[column - 1] ?? ''}
                    </td>
                  )}
                </For>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </section>
  )
}
