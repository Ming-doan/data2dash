import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import IconPlus from '~icons/lucide/plus'
import { IconButton } from './IconButton'

describe('IconButton', () => {
  it('has the label as its name and ignores clicks while disabled', () => {
    const onClick = vi.fn()
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <IconButton label="Add item" icon={<IconPlus />} onClick={onClick} />
          <IconButton label="Disabled action" icon={<IconPlus />} disabled onClick={onClick} />
        </div>
      ),
      container,
    )

    try {
      flush()
      const [add, disabled] = container.querySelectorAll('button')
      expect(add?.getAttribute('aria-label')).toBe('Add item')
      add?.click()
      disabled?.click()
      expect(onClick).toHaveBeenCalledTimes(1)
      expect(disabled?.getAttribute('aria-disabled')).toBe('true')
    } finally {
      dispose()
    }
  })

  it('does not compile without a label', () => {
    // `pnpm typecheck` fails when this line stops being an error.
    // @ts-expect-error
    const unlabeled = () => <IconButton icon={<IconPlus />} />
    expect(unlabeled).toBeTypeOf('function')
  })
})
