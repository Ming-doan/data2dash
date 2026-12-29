import { createEffect, createMemo, createSignal, For, Show } from 'solid-js'
import IconChevronDown from '~icons/lucide/chevron-down'
import IconChevronRight from '~icons/lucide/chevron-right'
import { Button, Input } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { chosenCount, type SchemaItem, type TreeRow, visibleRows } from './tablesModel'

const ROW_PX = 36
const HEIGHT_PX = 360
const EXTRA_ROWS = 8

/**
 * Chooses schemas and tables. Only the rows in view are in the page, so that a database with
 * thousands of tables stays fast.
 */
export function TableChooser(props: {
  schemas: readonly SchemaItem[]
  excluded: ReadonlySet<string>
  onExcluded: (excluded: Set<string>) => void
}) {
  const { t } = useI18n()
  const [search, setSearch] = createSignal('')
  const [closed, setClosed] = createSignal<ReadonlySet<string>>(new Set())
  const [scrollTop, setScrollTop] = createSignal(0)
  let list: HTMLElement | undefined

  const rows = createMemo(() => visibleRows(props.schemas, search(), closed()))
  const count = createMemo(() => chosenCount(props.schemas, props.excluded))
  const inView = createMemo(() => {
    const start = Math.max(0, Math.floor(scrollTop() / ROW_PX) - EXTRA_ROWS)
    const end = start + Math.ceil(HEIGHT_PX / ROW_PX) + EXTRA_ROWS * 2
    return { start, rows: rows().slice(start, end) }
  })

  const choose = (keys: readonly string[], chosen: boolean) => {
    const next = new Set(props.excluded)
    for (const key of keys) {
      if (chosen) next.delete(key)
      else next.add(key)
    }
    props.onExcluded(next)
  }
  // With a search, "all" means all that the search shows.
  const chooseShown = (chosen: boolean) => {
    const open = visibleRows(props.schemas, search(), new Set())
    choose(
      open.flatMap((row) => (row.type === 'table' ? [row.table.key] : [])),
      chosen,
    )
  }

  const toggleOpen = (id: string) => {
    const next = new Set(closed())
    if (!next.delete(id)) next.add(id)
    setClosed(next)
  }

  const schemaRow = (row: Extract<TreeRow, { type: 'schema' }>) => {
    const keys = () => row.shown.map((table) => table.key)
    const chosen = () => keys().filter((key) => !props.excluded.has(key)).length
    const open = () => search().trim() !== '' || !closed().has(row.schema.id)
    let box: HTMLInputElement | undefined
    createEffect(
      () => chosen() > 0 && chosen() < keys().length,
      (mixed) => {
        if (box) box.indeterminate = mixed
      },
    )
    return (
      <>
        <button
          type="button"
          class="flex size-7 shrink-0 items-center justify-center rounded-sm text-text-muted hover:bg-surface-active"
          aria-expanded={open() ? 'true' : 'false'}
          aria-label={t('sources.tables.toggle', { schema: row.schema.name })}
          onClick={() => toggleOpen(row.schema.id)}
        >
          <Show when={open()} fallback={<IconChevronRight class="size-4" aria-hidden="true" />}>
            <IconChevronDown class="size-4" aria-hidden="true" />
          </Show>
        </button>
        <label class="flex min-w-0 flex-1 cursor-pointer items-center gap-2 font-semibold">
          <input
            type="checkbox"
            class="size-4 shrink-0 accent-accent"
            checked={chosen() === keys().length}
            ref={(input) => {
              box = input
            }}
            onChange={(event) => choose(keys(), event.currentTarget.checked)}
          />
          <span class="truncate" title={row.schema.name}>
            {row.schema.name}
          </span>
          <span class="shrink-0 text-xs font-normal text-text-muted">
            {t('sources.tables.ofTotal', {
              chosen: String(chosen()),
              total: String(keys().length),
            })}
          </span>
        </label>
      </>
    )
  }

  const tableRow = (row: Extract<TreeRow, { type: 'table' }>) => (
    <label class="flex min-w-0 flex-1 cursor-pointer items-center gap-2 pl-9">
      <input
        type="checkbox"
        class="size-4 shrink-0 accent-accent"
        checked={!props.excluded.has(row.table.key)}
        onChange={(event) => choose([row.table.key], event.currentTarget.checked)}
      />
      <span class="truncate font-mono text-xs" title={row.table.name}>
        {row.table.name}
      </span>
      <Show when={row.table.kind !== 'table'}>
        <span class="shrink-0 text-xs text-text-muted">{t('sources.tables.view')}</span>
      </Show>
    </label>
  )

  return (
    <div class="flex min-w-0 flex-col gap-3" data-testid="table-chooser">
      <Input
        type="search"
        label={t('sources.tables.search')}
        value={search()}
        onChange={(value) => {
          setSearch(value)
          setScrollTop(0)
          if (list) list.scrollTop = 0
        }}
        class="max-w-md"
      />
      <div class="flex flex-wrap items-center gap-2">
        <Button variant="secondary" size="sm" onClick={() => chooseShown(true)}>
          {t('sources.tables.all')}
        </Button>
        <Button variant="secondary" size="sm" onClick={() => chooseShown(false)}>
          {t('sources.tables.none')}
        </Button>
        <p role="status" class="m-0 text-sm text-text" data-testid="table-count">
          {t('sources.tables.count', {
            chosen: String(count().chosen),
            total: String(count().total),
          })}
        </p>
      </div>
      <Show
        when={rows().length > 0}
        fallback={<p class="m-0 text-sm text-text-muted">{t('sources.tables.noMatch')}</p>}
      >
        <section
          ref={(el) => {
            list = el
          }}
          class="overflow-y-auto rounded-sm border border-border"
          style={{ height: `${Math.min(HEIGHT_PX, rows().length * ROW_PX + 2)}px` }}
          onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
          aria-label={t('sources.tables.list')}
        >
          <div style={{ height: `${rows().length * ROW_PX}px`, position: 'relative' }}>
            <ul
              class="absolute inset-x-0 m-0 list-none p-0"
              style={{ top: `${inView().start * ROW_PX}px` }}
            >
              <For each={inView().rows}>
                {(row) => (
                  <li
                    class="flex items-center gap-1 px-2 text-sm text-text hover:bg-surface-hover"
                    style={{ height: `${ROW_PX}px` }}
                  >
                    {row.type === 'schema' ? schemaRow(row) : tableRow(row)}
                  </li>
                )}
              </For>
            </ul>
          </div>
        </section>
      </Show>
    </div>
  )
}
