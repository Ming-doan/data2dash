import { createMemo, createSignal, Match, Show, Switch, untrack } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { flattenTree, Input, TREE_ROW_HEIGHT_PX, Tree, type TreeNode } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { Source } from '../api'
import { LoadError, Working } from '../LoadState'
import { buildNodes, buildSearchNodes, parentIds, parseNodeId } from './catalogNodes'
import type { createCatalog } from './createCatalog'
import { createSearch } from './createSearch'
import { createRange, createViewport, scrolledTo } from './createViewport'

export interface Selection {
  sourceId?: string | undefined
  tableId?: string | undefined
}

/** The tree of sources with its search. */
export function CatalogTree(props: {
  projectId: string
  sources: Source[]
  catalog: ReturnType<typeof createCatalog>
  selection: Selection
  onSelect: (selection: Selection) => void
}) {
  const { t } = useI18n()
  const catalog = untrack(() => props.catalog)
  const search = createSearch(untrack(() => props.projectId))
  const viewport = createViewport()
  /** In a search everything is open, but for what the user has closed. */
  const [closed, setClosed] = createSignal<ReadonlySet<string>>(new Set())

  const found = () => {
    const state = search.state()
    return state.status === 'ready' ? state.result : undefined
  }
  const searching = () => search.state().status !== 'off'

  const nodes = createMemo<TreeNode[]>(() => {
    if (searching()) return buildSearchNodes(props.sources, found()?.matches ?? [])
    return buildNodes(props.sources, catalog.loaded(), {
      noTables: t('explore.tree.noTables'),
      noColumns: t('explore.tree.noColumns'),
      retry: (message) => t('explore.tree.retry', { message }),
    })
  })
  const expanded = createMemo<ReadonlySet<string>>(() =>
    searching()
      ? new Set(parentIds(nodes()).filter((id) => !closed().has(id)))
      : catalog.expanded(),
  )
  const items = createMemo(() => flattenTree(nodes(), expanded()))
  const range = createRange({
    offset: () => viewport.view().top,
    size: () => viewport.view().height,
    itemSize: TREE_ROW_HEIGHT_PX,
    count: () => items().length,
    overscan: 8,
  })

  const selectedId = createMemo(() => {
    const { sourceId, tableId } = props.selection
    if (sourceId && tableId) return `table:${sourceId}:${tableId}`
    return sourceId ? `source:${sourceId}` : undefined
  })

  const setOpen = (node: TreeNode, open: boolean) => {
    if (!untrack(searching)) {
      catalog.setOpen(node.id, open)
      return
    }
    setClosed((all) => {
      const next = new Set(all)
      if (open) next.delete(node.id)
      else next.add(node.id)
      return next
    })
  }

  const select = (node: TreeNode) => {
    const ref = parseNodeId(node.id)
    if (ref.kind === 'table') {
      props.onSelect({ sourceId: ref.sourceId, tableId: ref.id })
    } else if (ref.kind === 'column') {
      props.onSelect({ sourceId: ref.sourceId, tableId: ref.tableId })
    } else if (ref.kind === 'retry') {
      void catalog.load(ref.id)
    } else if (ref.kind === 'source' || ref.kind === 'schema') {
      if (ref.kind === 'source') props.onSelect({ sourceId: ref.sourceId })
      setOpen(node, !untrack(expanded).has(node.id))
    }
  }

  const scrollTo = (index: number) => {
    const element = viewport.element()
    if (!element) return
    element.scrollTop = scrolledTo(
      element.scrollTop,
      element.clientHeight,
      index * TREE_ROW_HEIGHT_PX,
      TREE_ROW_HEIGHT_PX,
    )
  }

  return (
    <div class="flex min-w-0 flex-col gap-2">
      <Input
        type="search"
        label={t('explore.search.label')}
        value={search.text()}
        onChange={(value: string) => {
          setClosed(new Set<string>())
          const element = viewport.element()
          if (element) element.scrollTop = 0
          search.change(value)
        }}
        data-testid="catalog-search"
      />
      <Switch>
        <Match when={search.state().status === 'searching'}>
          <Working text={t('explore.search.working')} />
        </Match>
        <Match
          when={(() => {
            const state = search.state()
            return state.status === 'error' ? state : undefined
          })()}
        >
          {(state) => (
            <LoadError error={state().error} onRetry={() => search.retry(search.text())} />
          )}
        </Match>
        <Match when={found()?.matches.length === 0}>
          <p role="status" class="m-0 text-sm text-text-muted" data-testid="search-none">
            {t('explore.search.none')}
          </p>
        </Match>
      </Switch>
      <Show when={found()?.more}>
        <p role="status" class="m-0 text-xs text-text-muted" data-testid="search-more">
          {t('explore.search.more')}
        </p>
      </Show>
      <Show when={!searching() || (found()?.matches.length ?? 0) > 0}>
        <Tree
          label={t('explore.tree.label')}
          nodes={nodes()}
          expandedIds={expanded()}
          onToggleExpand={setOpen}
          selectedId={selectedId()}
          onSelect={select}
          range={range()}
          onScrollToIndex={scrollTo}
          scrollContainerRef={viewport.ref}
          maxHeight="min(32rem, 70dvh)"
          error={catalog.error() ? translateApiError(t, catalog.error()) : undefined}
          data-testid="catalog-tree"
        />
      </Show>
    </div>
  )
}
