import { render } from '@solidjs/web'
import { describe, expect, it } from 'vitest'
import { Button } from '../Button/Button'
import { EmptyState } from './EmptyState'

describe('EmptyState', () => {
  it('renders title, description, and action buttons', () => {
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <EmptyState
          title="No projects yet"
          description="Create your first project to connect a data source."
          action={<Button variant="primary">New project</Button>}
        />
      ),
      container,
    )

    try {
      expect(container.textContent).toContain('No projects yet')
      expect(container.textContent).toContain('Create your first project')
      expect(container.querySelector('button')?.textContent).toBe('New project')
    } finally {
      dispose()
    }
  })
})
