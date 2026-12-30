import { type JSX, render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import type { IndexRange } from '../virtual'
import { flattenTree, type TreeNode } from './flattenTree'
import { Tree } from './Tree'

const NODES: TreeNode[] = [
  {
    id: 'src',
    label: 'analytics_db',
    kind: 'source',
    children: [
      {
        id: 'orders',
        label: 'orders',
        kind: 'table',
        children: [{ id: 'order-id', label: 'order_id', kind: 'column' }],
      },
      { id: 'users', label: 'users', kind: 'table' },
    ],
  },
]

function mount(node: () => JSX.Element) {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const dispose = render(() => <I18nProvider>{node()}</I18nProvider>, container)
  flush()
  return {
    items: () => [...container.querySelectorAll<HTMLElement>('[role="treeitem"]')],
    dispose: () => {
      dispose()
      container.remove()
    },
  }
}

function press(key: string) {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }))
  flush()
}

describe('Tree', () => {
  it('flattens only the open nodes', () => {
    expect(flattenTree(NODES, new Set())).toHaveLength(1)
    expect(flattenTree(NODES, new Set(['src']))).toHaveLength(3)
  })

  it('opens, moves and selects with the keyboard', () => {
    const onSelect = vi.fn()
    const view = mount(() => (
      <Tree label="Schema" nodes={NODES} onSelect={(node) => onSelect(node.id)} />
    ))

    try {
      view.items()[0]?.focus()
      press('ArrowRight')
      expect(view.items()).toHaveLength(3)
      press('ArrowRight')
      expect(document.activeElement?.textContent).toBe('orders')
      press('Enter')
      expect(onSelect).toHaveBeenCalledWith('orders')
      press('ArrowLeft')
      expect(document.activeElement?.textContent).toBe('analytics_db')
      press('ArrowLeft')
      expect(view.items()).toHaveLength(1)
    } finally {
      view.dispose()
    }
  })

  it('renders only the given range and asks to scroll for an item outside it', () => {
    const [range, setRange] = createSignal<IndexRange>({ start: 0, end: 2 })
    const onScrollToIndex = vi.fn((index: number) => setRange({ start: index - 1, end: index + 1 }))
    const view = mount(() => (
      <Tree
        label="Schema"
        nodes={NODES}
        defaultExpandedIds={['src']}
        range={range()}
        onScrollToIndex={onScrollToIndex}
      />
    ))

    try {
      expect(view.items()).toHaveLength(2)
      view.items()[0]?.focus()
      press('End')
      expect(onScrollToIndex).toHaveBeenCalledWith(2)
      expect(document.activeElement?.textContent).toBe('users')
      expect(document.activeElement?.getAttribute('aria-posinset')).toBe('2')
    } finally {
      view.dispose()
    }
  })

  it('moves to the item that starts with what is typed', () => {
    const view = mount(() => <Tree label="Schema" nodes={NODES} defaultExpandedIds={['src']} />)

    try {
      view.items()[0]?.focus()
      press('u')
      expect(document.activeElement?.textContent).toBe('users')
    } finally {
      view.dispose()
    }
  })
})
