import { Show } from 'solid-js'
import { Checkbox, Input } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { SheetHead } from '../api'
import { ColumnTypes } from './ColumnTypes'
import { columnLetter, type Draft, headerAllowed, rangeOf } from './drafts'
import { LayoutGrid } from './LayoutGrid'

/** One table of the file: whether to use it, its name, where it is and the types of its columns. */
export function TableEditor(props: {
  draft: Draft
  sheet: SheetHead | undefined
  onChange: (patch: Partial<Draft>) => void
}) {
  const { t } = useI18n()
  const column = (text: string) => (/^\d+$/.test(text) ? columnLetter(Number(text)) : '')

  return (
    <fieldset
      class="m-0 flex min-w-0 flex-col gap-3 rounded-sm border border-border p-3"
      data-testid="table-editor"
    >
      <legend class="px-1 text-sm font-semibold text-text break-all">
        <Show when={props.draft.sheet} fallback={props.draft.name}>
          {t('sources.files.tableOnSheet', {
            name: props.draft.name,
            sheet: props.draft.sheet ?? '',
          })}
        </Show>
      </legend>
      <Checkbox
        label={t('sources.files.use')}
        checked={props.draft.included}
        onChange={(included) => props.onChange({ included })}
      />
      <Show when={props.draft.included}>
        <Input
          label={t('sources.files.tableName')}
          required
          value={props.draft.name}
          onChange={(name) => props.onChange({ name })}
          class="max-w-md"
        />
        <div class="grid grid-cols-2 gap-3 sm:grid-cols-5">
          <Input
            label={t('sources.files.firstRow')}
            inputmode="numeric"
            value={props.draft.firstRow}
            onChange={(firstRow) => props.onChange({ firstRow })}
          />
          <Input
            label={t('sources.files.lastRow')}
            inputmode="numeric"
            value={props.draft.lastRow}
            onChange={(lastRow) => props.onChange({ lastRow })}
          />
          <Input
            label={t('sources.files.firstColumn')}
            inputmode="numeric"
            description={column(props.draft.firstColumn)}
            value={props.draft.firstColumn}
            onChange={(firstColumn) => props.onChange({ firstColumn })}
          />
          <Input
            label={t('sources.files.lastColumn')}
            inputmode="numeric"
            description={column(props.draft.lastColumn)}
            value={props.draft.lastColumn}
            onChange={(lastColumn) => props.onChange({ lastColumn })}
          />
          <Input
            label={t('sources.files.headerRow')}
            inputmode="numeric"
            error={headerAllowed(props.draft) ? undefined : t('sources.files.headerOutside')}
            value={props.draft.headerRow}
            onChange={(headerRow) => props.onChange({ headerRow })}
          />
        </div>
        <Show when={!rangeOf(props.draft)}>
          <p role="alert" class="m-0 text-xs font-medium text-status-err">
            {t('sources.files.rangeInvalid')}
          </p>
        </Show>
        <Show when={props.sheet}>
          {(sheet) => <LayoutGrid sheet={sheet()} draft={props.draft} />}
        </Show>
        <Show when={props.draft.found}>
          {(table) => (
            <>
              <p class="m-0 text-xs text-text-muted">
                {t('sources.files.rows', { count: String(table().row_count) })}
              </p>
              <ColumnTypes
                table={table()}
                chosen={props.draft.types}
                onChoose={(chosenColumn, type) =>
                  props.onChange({ types: new Map(props.draft.types).set(chosenColumn, type) })
                }
              />
            </>
          )}
        </Show>
      </Show>
    </fieldset>
  )
}
