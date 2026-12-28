import type { JSX } from '@solidjs/web'

/** What a button or an icon button takes when `href` makes it a link. */
export type LinkAttributes = Pick<
  JSX.AnchorHTMLAttributes<HTMLAnchorElement>,
  'target' | 'rel' | 'download' | 'hreflang' | 'referrerpolicy'
>

/** A new tab gets no handle on this page, and does not learn its address. */
export function safeRel(
  target: LinkAttributes['target'],
  rel: LinkAttributes['rel'],
): LinkAttributes['rel'] {
  if (target !== '_blank') return rel
  const given = typeof rel === 'string' ? rel.split(/\s+/).filter(Boolean) : []
  return [...new Set([...given, 'noopener', 'noreferrer'])].join(' ')
}
