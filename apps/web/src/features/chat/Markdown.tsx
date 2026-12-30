import type { JSX } from '@solidjs/web'
import { marked, type Token, type Tokens } from 'marked'
import { createMemo, For } from 'solid-js'

export interface MarkdownProps {
  text: string
  class?: string | undefined
}

function isSafeHref(href: string): boolean {
  const trimmed = href.trim()
  if (trimmed.startsWith('/') || trimmed.startsWith('#')) return true
  try {
    const parsed = new URL(trimmed)
    return parsed.protocol === 'http:' || parsed.protocol === 'https:'
  } catch {
    return false
  }
}

function renderInline(tokens: readonly Token[] | undefined): JSX.Element {
  if (!tokens || tokens.length === 0) return null
  return (
    <For each={tokens}>
      {(token) => {
        switch (token.type) {
          case 'text': {
            const t = token as Tokens.Text
            return t.tokens ? renderInline(t.tokens) : <>{t.text}</>
          }
          case 'strong':
            return (
              <strong class="font-semibold">{renderInline((token as Tokens.Strong).tokens)}</strong>
            )
          case 'em':
            return <em class="italic">{renderInline((token as Tokens.Em).tokens)}</em>
          case 'del':
            return <del class="line-through">{renderInline((token as Tokens.Del).tokens)}</del>
          case 'codespan':
            return (
              <code class="rounded-xs bg-surface px-1 py-0.5 font-mono text-xs text-text">
                {(token as Tokens.Codespan).text}
              </code>
            )
          case 'br':
            return <br />
          case 'escape':
            return <>{(token as Tokens.Escape).text}</>
          case 'link': {
            const link = token as Tokens.Link
            if (!isSafeHref(link.href)) {
              return <span>{renderInline(link.tokens)}</span>
            }
            return (
              <a
                href={link.href}
                target="_blank"
                rel="noopener noreferrer"
                class="text-accent-fg underline hover:text-accent"
              >
                {renderInline(link.tokens)}
              </a>
            )
          }
          case 'image': {
            // Remote images are disabled for security/privacy; render alt text as plain text.
            const img = token as Tokens.Image
            return <span class="text-text-muted">{img.text || img.href}</span>
          }
          case 'html':
            // Raw HTML is never parsed or injected; show as literal text.
            return <span>{token.raw}</span>
          default:
            return <span>{token.raw}</span>
        }
      }}
    </For>
  )
}

function renderBlocks(tokens: readonly Token[]): JSX.Element {
  return (
    <For each={tokens}>
      {(token) => {
        switch (token.type) {
          case 'space':
            return null
          case 'heading': {
            const h = token as Tokens.Heading
            const content = renderInline(h.tokens)
            switch (h.depth) {
              case 1:
                return <h1 class="m-0 mt-3 text-base font-bold text-text">{content}</h1>
              case 2:
                return <h2 class="m-0 mt-3 text-sm font-bold text-text">{content}</h2>
              case 3:
                return <h3 class="m-0 mt-2 text-sm font-semibold text-text">{content}</h3>
              default:
                return <h4 class="m-0 mt-2 text-xs font-semibold text-text">{content}</h4>
            }
          }
          case 'paragraph':
            return (
              <p class="m-0 text-sm leading-relaxed text-text">
                {renderInline((token as Tokens.Paragraph).tokens)}
              </p>
            )
          case 'text': {
            const t = token as Tokens.Text
            return (
              <p class="m-0 text-sm leading-relaxed text-text">
                {t.tokens ? renderInline(t.tokens) : t.text}
              </p>
            )
          }
          case 'code': {
            const code = token as Tokens.Code
            return (
              <pre class="m-0 overflow-x-auto rounded-sm border border-border bg-surface p-3 font-mono text-xs text-text">
                <code>{code.text}</code>
              </pre>
            )
          }
          case 'blockquote':
            return (
              <blockquote class="m-0 border-l-2 border-border-strong pl-3 text-text-muted">
                {renderBlocks((token as Tokens.Blockquote).tokens)}
              </blockquote>
            )
          case 'list': {
            const list = token as Tokens.List
            const items = (
              <For each={list.items}>
                {(item) => (
                  <li class="text-sm leading-relaxed text-text">{renderBlocks(item.tokens)}</li>
                )}
              </For>
            )
            return list.ordered ? (
              <ol class="m-0 list-decimal space-y-1 pl-5">{items}</ol>
            ) : (
              <ul class="m-0 list-disc space-y-1 pl-5">{items}</ul>
            )
          }
          case 'table': {
            const table = token as Tokens.Table
            return (
              <div class="overflow-x-auto rounded-sm border border-border">
                <table class="w-full border-collapse text-left text-xs">
                  <thead class="bg-surface">
                    <tr>
                      <For each={table.header}>
                        {(cell) => (
                          <th class="border-b border-border px-2.5 py-1.5 font-semibold text-text">
                            {renderInline(cell.tokens)}
                          </th>
                        )}
                      </For>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={table.rows}>
                      {(row) => (
                        <tr class="border-b border-border last:border-b-0">
                          <For each={row}>
                            {(cell) => (
                              <td class="px-2.5 py-1.5 text-text">{renderInline(cell.tokens)}</td>
                            )}
                          </For>
                        </tr>
                      )}
                    </For>
                  </tbody>
                </table>
              </div>
            )
          }
          case 'hr':
            return <hr class="my-2 border-0 border-t border-border" />
          case 'html':
            return <p class="m-0 font-mono text-xs text-text">{token.raw}</p>
          default:
            return <p class="m-0 text-sm text-text">{token.raw}</p>
        }
      }}
    </For>
  )
}

/** Renders Markdown via marked's lexer into SolidJS JSX with HTML and remote images disabled. */
export function Markdown(props: MarkdownProps) {
  const tokens = createMemo(() => marked.lexer(props.text, { gfm: true, breaks: true }))
  return (
    <div class={['flex flex-col gap-2 break-words', props.class]} data-testid="markdown-content">
      {renderBlocks(tokens())}
    </div>
  )
}
