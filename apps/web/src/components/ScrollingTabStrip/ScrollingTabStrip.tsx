import type { JSX } from '@solidjs/web'
import { createEffect, createSignal, For, onSettled, Show } from 'solid-js'
import IconChevronLeft from '~icons/lucide/chevron-left'
import IconChevronRight from '~icons/lucide/chevron-right'
import { useI18n } from '../../i18n/context'
import { CountChip } from '../CountChip'
import { IconButton } from '../IconButton/IconButton'
import { byId } from '../keys'

export interface ScrollingTabItem {
  id: string
  label: string
  disabled?: boolean | undefined
  badge?: string | number | undefined
}

export interface ScrollingTabStripProps {
  tabs: readonly ScrollingTabItem[]
  activeId: string
  onSelect: (id: string) => void
  /** Stays at the right while the tabs scroll. */
  trailingAction?: JSX.Element | undefined
  ariaLabel: string
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function ScrollingTabStrip(props: ScrollingTabStripProps) {
  const { t } = useI18n()
  let scrollerRef: HTMLDivElement | undefined
  const [scroll, setScroll] = createSignal({ overflows: false, atStart: true, atEnd: true })

  const measure = () => {
    if (!scrollerRef) return
    const { scrollLeft, scrollWidth, clientWidth } = scrollerRef
    setScroll({
      overflows: scrollWidth > clientWidth + 1,
      atStart: scrollLeft <= 1,
      atEnd: scrollLeft + clientWidth >= scrollWidth - 1,
    })
  }

  const tabElement = (id: string) =>
    scrollerRef?.querySelector<HTMLElement>(`[data-tab-id="${CSS.escape(id)}"]`)

  /** Scrolls the row of tabs only. `scrollIntoView` would also scroll the page. */
  const reveal = (tab: HTMLElement | null | undefined) => {
    if (!scrollerRef || !tab) return
    const frame = scrollerRef.getBoundingClientRect()
    const box = tab.getBoundingClientRect()
    if (box.left < frame.left) scrollerRef.scrollLeft -= frame.left - box.left
    else if (box.right > frame.right) scrollerRef.scrollLeft += box.right - frame.right
  }

  onSettled(() => {
    if (!scrollerRef) return
    const observer = new ResizeObserver(measure)
    observer.observe(scrollerRef)
    return () => observer.disconnect()
  })

  createEffect(
    () => [props.activeId, props.tabs] as const,
    ([activeId]) => {
      reveal(tabElement(activeId))
      measure()
    },
  )

  /** The tab that the Tab key reaches: the active one, or the first enabled one. */
  const tabStop = () => {
    const enabled = props.tabs.filter((tab) => !tab.disabled)
    return (enabled.find((tab) => tab.id === props.activeId) ?? enabled[0])?.id
  }

  const handleKeyDown = (event: KeyboardEvent, id: string) => {
    const enabled = props.tabs.filter((tab) => !tab.disabled)
    const position = enabled.findIndex((tab) => tab.id === id)
    const next = {
      ArrowRight: enabled[(position + 1) % enabled.length],
      ArrowLeft: enabled[(position - 1 + enabled.length) % enabled.length],
      Home: enabled[0],
      End: enabled[enabled.length - 1],
    }[event.key]
    if (!next) return
    event.preventDefault()
    props.onSelect(next.id)
    tabElement(next.id)?.focus()
  }

  const scrollButton = (direction: 'left' | 'right') => (
    <Show when={scroll().overflows}>
      <div
        class={[
          'flex shrink-0 items-center bg-surface px-1 border-border',
          direction === 'left' ? 'border-r' : 'border-l',
        ]}
      >
        <IconButton
          label={direction === 'left' ? t('ui.scrollLeft') : t('ui.scrollRight')}
          variant="ghost"
          size="sm"
          disabled={direction === 'left' ? scroll().atStart : scroll().atEnd}
          icon={
            direction === 'left' ? (
              <IconChevronLeft class="size-4" aria-hidden="true" />
            ) : (
              <IconChevronRight class="size-4" aria-hidden="true" />
            )
          }
          onClick={() =>
            scrollerRef?.scrollBy({ left: direction === 'left' ? -180 : 180, behavior: 'smooth' })
          }
        />
      </div>
    </Show>
  )

  return (
    <div
      data-testid={props['data-testid']}
      class={[
        'flex min-h-10 w-full min-w-0 items-stretch border-b border-border bg-bg',
        props.class,
      ]}
    >
      {scrollButton('left')}
      <div
        ref={(el) => {
          scrollerRef = el
        }}
        role="tablist"
        aria-label={props.ariaLabel}
        onScroll={measure}
        class="flex min-w-0 flex-1 items-stretch overflow-x-auto [scrollbar-width:none]"
      >
        <For each={props.tabs} keyed={byId}>
          {(tab) => (
            <button
              type="button"
              role="tab"
              data-tab-id={tab().id}
              aria-selected={props.activeId === tab().id ? 'true' : 'false'}
              tabindex={tabStop() === tab().id ? 0 : -1}
              disabled={Boolean(tab().disabled)}
              onClick={() => props.onSelect(tab().id)}
              onKeyDown={(event) => handleKeyDown(event, tab().id)}
              class={[
                'inline-flex shrink-0 items-center gap-2 whitespace-nowrap border-r border-b-2 border-border px-3.5 py-2 text-sm transition-colors -outline-offset-2 disabled:cursor-not-allowed disabled:opacity-45',
                props.activeId === tab().id
                  ? 'border-b-accent bg-surface font-semibold text-text'
                  : 'border-b-transparent bg-bg text-text-muted not-disabled:hover:bg-surface not-disabled:hover:text-text',
              ]}
            >
              <span class="max-w-48 truncate">{tab().label}</span>
              <CountChip value={tab().badge} />
            </button>
          )}
        </For>
      </div>
      {scrollButton('right')}

      <Show when={props.trailingAction}>
        {(action) => (
          <div class="flex shrink-0 items-center border-l border-border bg-bg px-2 py-1">
            {action()}
          </div>
        )}
      </Show>
    </div>
  )
}
