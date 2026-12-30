import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it } from 'vitest'
import { Markdown } from './Markdown'

describe('Markdown', () => {
  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('renders <script> tags as literal text without creating script elements', () => {
    const dispose = render(
      () => <Markdown text={'Hello <script>alert("xss")</script> **world**'} />,
      document.body,
    )
    flush()

    expect(document.querySelectorAll('script')).toHaveLength(0)
    expect(document.body.textContent).toContain('<script>alert("xss")</script>')
    expect(document.querySelector('strong')?.textContent).toBe('world')
    dispose()
  })

  it('neutralizes javascript: links and blocks remote <img> elements', () => {
    const dispose = render(
      () => (
        <Markdown
          text={
            '[bad](javascript:alert(1)) [ok](https://example.com) ![chart](https://example.com/a.png)'
          }
        />
      ),
      document.body,
    )
    flush()

    expect(document.querySelectorAll('img')).toHaveLength(0)
    const links = document.querySelectorAll('a')
    expect(links).toHaveLength(1)
    expect(links[0]?.getAttribute('href')).toBe('https://example.com')
    expect(links[0]?.getAttribute('rel')).toBe('noopener noreferrer')
    expect(document.body.textContent).toContain('bad')
    expect(document.body.textContent).toContain('chart')
    dispose()
  })
})
