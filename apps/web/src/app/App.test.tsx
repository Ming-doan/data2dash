import { render } from '@solidjs/web'
import { expect, it } from 'vitest'
import { App } from './App'

it('shows the product name', () => {
  const container = document.createElement('div')

  const dispose = render(() => <App />, container)

  expect(container.querySelector('h1')?.textContent).toBe('Data2Dash')
  dispose()
})
