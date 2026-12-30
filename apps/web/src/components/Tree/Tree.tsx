import { createEffect, createMemo, createSignal, For, Show, untrack } from 'solid-js'
import IconChevronDown from '~icons/lucide/chevron-down'
import IconChevronRight from '~icons/lucide/chevron-right'
import IconLoaderCircle from '~icons/lucide/loader-circle'
import { useI18n } from '../../i18n/context'
import { EmptyState } from '../EmptyState/EmptyState'
import { byId } from '../keys'
import { Skeleton } from '../Skeleton/Skeleton'
import { clampRange, type IndexRange } from '../virtual'
import { type FlatTreeItem, flattenTree, type TreeNode } from './flattenTree'
import { TreeNodeIcon } from './TreeNodeIcon'

/** Every row has this height, so a virtualiser can work out positions. */
export const TREE_ROW_HEIGHT_PX = 32
const INDENT_PX = 16
/** A pause longer than this starts a new word of type-ahead. */
const TYPE_AHEAD_MS = 500

export interface TreeProps {
  nodes: readonly TreeNode[]
  /** The accessible name. */
  label: string
  expandedIds?: ReadonlySet<string> | undefined
  defaultExpandedIds?: readonly string[] | undefined
  onToggleExpand?: ((node: TreeNode, expanded: boolean) => void) | undefined
  selectedId?: string | undefined
  onSelect?: ((node: TreeNode) => void) | undefined
  loading?: boolean | undefined
  error?: string | undefined
  /** Virtual scrolling: only these items of `flattenTree(nodes, expandedIds)` are in the page. */
  range?: IndexRange | undefined
  /** The keyboard moved to an item outside the range. The caller scrolls there. */
  onScrollToIndex?: ((index: number) => void) | undefined
  scrollContainerRef?: ((el: HTMLDivElement) => void) | undefined
  maxHeight?: string | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function Tree(props: TreeProps) {
  const { t } = useI18n()
  let treeRef: HTMLDivElement | undefined
  let pendingFocus: string | undefined
  let typed = ''
  let typedAt = 0
  const [internalExpanded, setInternalExpanded] = createSignal<ReadonlySet<string>>(
    new Set(untrack(() => props.defaultExpandedIds)),
  )
  const [focusedId, setFocusedId] = createSignal<string>()

  const items = createMemo(() => flattenTree(props.nodes, props.expandedIds ?? internalExpanded()))
  const range = createMemo(() => clampRange(items().length, props.range))
  const visibleItems = createMemo(() => items().slice(range().start, range().end))

  /** The one item that the Tab key reaches. It is always a rendered one. */
  const tabStop = createMemo(() => {
    const visible = visibleItems()
    const isVisible = (id: string | undefined) => visible.some((item) => item.node.id === id)
    if (isVisible(focusedId())) return focusedId()
    if (isVisible(props.selectedId)) return props.selectedId
    return visible[0]?.node.id
  })

  const rowElement = (id: string) =>
    treeRef?.querySelector<HTMLElement>(`[data-tree-id="${CSS.escape(id)}"]`)

  createEffect(range, () => {
    const element = pendingFocus ? rowElement(pendingFocus) : undefined
    if (element) {
      pendingFocus = undefined
      element.focus()
    }
  })

  const moveTo = (index: number) => {
    const id = items()[index]?.node.id
    if (id === undefined) return
    setFocusedId(id)
    const element = rowElement(id)
    if (element) {
      element.focus()
    } else {
      pendingFocus = id
      props.onScrollToIndex?.(index)
    }
  }

  const toggle = (item: FlatTreeItem) => {
    const next = !item.isExpanded
    if (props.expandedIds === undefined) {
      const expanded = new Set(internalExpanded())
      if (next) expanded.add(item.node.id)
      else expanded.delete(item.node.id)
      setInternalExpanded(expanded)
    }
    props.onToggleExpand?.(item.node, next)
  }

  const select = (node: TreeNode) => {
    if (!node.disabled) props.onSelect?.(node)
  }

  /** Moves to the next item whose label starts with what was typed. */
  const typeAhead = (key: string, index: number) => {
    const now = Date.now()
    typed = (now - typedAt > TYPE_AHEAD_MS ? '' : typed) + key.toLocaleLowerCase()
    typedAt = now
    const all = items()
    // A first letter leaves the current item, more letters may stay on it.
    const first = typed.length === 1 ? index + 1 : index
    for (let step = 0; step < all.length; step++) {
      const at = (first + step) % all.length
      if (all[at]?.node.label.toLocaleLowerCase().startsWith(typed)) {
        moveTo(at)
        return
      }
    }
  }

  const handleKeyDown = (event: KeyboardEvent, item: FlatTreeItem, index: number) => {
    const actions: Record<string, () => void> = {
      ArrowDown: () => moveTo(index + 1),
      ArrowUp: () => moveTo(index - 1),
      Home: () => moveTo(0),
      End: () => moveTo(items().length - 1),
      ArrowRight: () => {
        if (item.hasChildren && !item.isExpanded) toggle(item)
        else if (item.isExpanded && item.node.children?.length) moveTo(index + 1)
      },
      ArrowLeft: () => {
        if (item.isExpanded) toggle(item)
        else moveTo(items().findIndex((other) => other.node.id === item.parentId))
      },
      Enter: () => select(item.node),
      ' ': () => select(item.node),
    }
    const action = actions[event.key]
    if (action) {
      event.preventDefault()
      action()
    } else if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault()
      typeAhead(event.key, index)
    }
  }

  const row = (item: () => FlatTreeItem, index: () => number) => {
    const isSelected = () => props.selectedId === item().node.id
    return (
      <div
        role="treeitem"
        data-tree-id={item().node.id}
        aria-level={item().depth}
        aria-setsize={item().setSize}
        aria-posinset={item().posInSet}
        aria-expanded={item().hasChildren ? (item().isExpanded ? 'true' : 'false') : undefined}
        aria-selected={isSelected() ? 'true' : 'false'}
        aria-disabled={item().node.disabled ? 'true' : undefined}
        aria-busy={item().node.loading ? 'true' : undefined}
        tabindex={tabStop() === item().node.id ? 0 : -1}
        style={{
          height: `${TREE_ROW_HEIGHT_PX}px`,
          'padding-left': `${(item().depth - 1) * INDENT_PX + 6}px`,
        }}
        onFocus={() => setFocusedId(item().node.id)}
        onKeyDown={(event) => handleKeyDown(event, item(), range().start + index())}
        onClick={() => {
          setFocusedId(item().node.id)
          select(item().node)
        }}
        class={[
          'flex select-none items-center justify-between gap-2 border-b border-l-2 border-border pr-3 text-sm text-text -outline-offset-2 last:border-b-0',
          isSelected()
            ? 'border-l-accent bg-accent-subtle font-semibold'
            : 'border-l-transparent bg-bg hover:bg-surface',
          item().node.disabled ? 'cursor-not-allowed text-text-muted' : 'cursor-pointer',
        ]}
      >
        <span class="flex min-w-0 items-center gap-1.5">
          {/* The mouse target of expand and collapse. The keyboard uses the arrow keys. */}
          <span
            aria-hidden="true"
            data-tree-toggle
            class="inline-flex size-5 shrink-0 items-center justify-center text-text-muted hover:text-text"
            onClick={(event) => {
              if (!item().hasChildren) return
              event.stopPropagation()
              toggle(item())
            }}
          >
            <Show
              when={!item().node.loading}
              fallback={<IconLoaderCircle class="size-3.5 animate-spin" />}
            >
              <Show when={item().hasChildren}>
                <Show when={item().isExpanded} fallback={<IconChevronRight class="size-3.5" />}>
                  <IconChevronDown class="size-3.5" />
                </Show>
              </Show>
            </Show>
          </span>
          <TreeNodeIcon kind={item().node.kind} />
          <span class="truncate">{item().node.label}</span>
        </span>
        <Show when={item().node.meta}>
          <span class="shrink-0 font-mono text-xs font-normal text-text-muted">
            {item().node.meta}
          </span>
        </Show>
      </div>
    )
  }

  const spacer = (count: number) => (
    <Show when={count > 0}>
      <div aria-hidden="true" style={{ height: `${count * TREE_ROW_HEIGHT_PX}px` }} />
    </Show>
  )

  return (
    <div
      ref={(el) => props.scrollContainerRef?.(el)}
      style={props.maxHeight ? { 'max-height': props.maxHeight } : undefined}
      class={['w-full min-w-0 overflow-auto rounded-sm border border-border bg-bg', props.class]}
      data-testid={props['data-testid']}
      aria-busy={props.loading ? 'true' : undefined}
    >
      <Show when={props.error}>
        <div
          role="alert"
          class="border-b border-border bg-status-err-bg px-3 py-2 text-xs font-medium text-status-err last:border-b-0"
        >
          {props.error}
        </div>
      </Show>
      <Show
        when={!props.loading}
        fallback={
          <div class="p-3">
            <span class="sr-only">{t('ui.loading')}</span>
            <Skeleton variant="text" lines={4} />
          </div>
        }
      >
        <Show
          when={items().length > 0}
          fallback={
            <Show when={!props.error}>
              <EmptyState title={t('ui.treeEmpty')} class="border-0" />
            </Show>
          }
        >
          <div
            ref={(el) => {
              treeRef = el
            }}
            role="tree"
            aria-label={props.label}
          >
            {spacer(range().start)}
            <For each={visibleItems()} keyed={(item) => byId(item.node)}>
              {row}
            </For>
            {spacer(items().length - range().end)}
          </div>
        </Show>
      </Show>
    </div>
  )
}
