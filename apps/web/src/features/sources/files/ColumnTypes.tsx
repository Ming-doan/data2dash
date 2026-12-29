import { For, Show } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import type { ColumnType, TablePreview } from '../api'

const TYPES = [
  'text',
  'integer',
  'number',
  'boolean',
  'date:dmy',
  'date:mdy',
  'timestamp:dmy',
  'timestamp:mdy',
] as const

function typeValue(type: ColumnType): string {
  return type.kind === 'date' || type.kind === 'timestamp'
    ? `${type.kind}:${type.order}`
    : type.kind
}

function typeOf(value: string): ColumnType {
  const [kind, order] = value.split(':')
  return (order ? { kind, order } : { kind }) as ColumnType
}

/** The type of each column, which the user can change when the file does not set it. */
export function ColumnTypes(props: {
  table: TablePreview
  chosen: ReadonlyMap<number, ColumnType>
  onChoose: (column: number, type: ColumnType) => void
}) {
  const { t } = useI18n()

  const typeName = (value: (typeof TYPES)[number]) => {
    switch (value) {
      case 'text':
        return t('sources.types.text')
      case 'integer':
        return t('sources.types.integer')
      case 'number':
        return t('sources.types.number')
      case 'boolean':
        return t('sources.types.boolean')
      case 'date:dmy':
        return t('sources.types.dateDmy')
      case 'date:mdy':
        return t('sources.types.dateMdy')
      case 'timestamp:dmy':
        return t('sources.types.timestampDmy')
      case 'timestamp:mdy':
        return t('sources.types.timestampMdy')
    }
  }
  // A problem must be seen without opening the list.
  const troubled = () =>
    props.table.columns.some((column) => column.issue || column.invalid_count > 0)

  return (
    <details class="w-full rounded-sm border border-border" open={troubled()}>
      <summary class="cursor-pointer px-3 py-2 text-sm font-medium text-text">
        {t('sources.files.columns', { count: String(props.table.columns.length) })}
      </summary>
      <ul class="m-0 max-h-72 list-none overflow-y-auto border-t border-border p-0">
        <For each={props.table.columns}>
          {(column) => {
            const current = () => {
              const type = props.chosen.get(column.column) ?? column.type
              return type ? typeValue(type) : undefined
            }
            return (
              <li class="flex flex-wrap items-center justify-between gap-2 border-b border-border px-3 py-1.5 last:border-b-0">
                <span class="min-w-0 font-mono text-xs break-all text-text">{column.name}</span>
                <Show
                  when={column.type}
                  fallback={<span class="text-xs text-text-muted">{column.data_type}</span>}
                >
                  <select
                    class="rounded-sm border border-border-strong bg-bg px-2 py-1 text-xs text-text"
                    aria-label={t('sources.files.typeOf', { column: column.name })}
                    onChange={(event) =>
                      props.onChoose(column.column, typeOf(event.currentTarget.value))
                    }
                  >
                    <For each={TYPES}>
                      {(value) => (
                        <option value={value} selected={current() === value}>
                          {typeName(value)}
                        </option>
                      )}
                    </For>
                  </select>
                </Show>
                <Show when={column.issue}>
                  <p class="m-0 w-full text-xs text-text">
                    {column.issue === 'mixed_dates'
                      ? t('sources.files.mixedDates')
                      : t('sources.files.ambiguousDates')}
                  </p>
                </Show>
                <Show when={column.invalid_count > 0}>
                  <p class="m-0 w-full text-xs font-medium text-status-err">
                    {t('sources.files.invalid', {
                      count: String(column.invalid_count),
                      examples: column.invalid_examples.join(', '),
                    })}
                  </p>
                </Show>
              </li>
            )
          }}
        </For>
      </ul>
    </details>
  )
}
