import type { JSX } from '@solidjs/web'

export function Section(props: { title: string; children: JSX.Element }) {
  return (
    <section class="d2d-grid border-b border-border md:grid-cols-2">
      <h2 class="m-0 !bg-surface px-4 py-2.5 text-sm font-semibold text-text md:col-span-2">
        {props.title}
      </h2>
      {props.children}
    </section>
  )
}

export function Cell(props: { title: string; wide?: boolean; children: JSX.Element }) {
  return (
    <div class={['flex flex-col items-start gap-3 p-4', props.wide ? 'md:col-span-2' : undefined]}>
      <h3 class="m-0 text-xs font-semibold uppercase tracking-wide text-text-muted">
        {props.title}
      </h3>
      {props.children}
    </div>
  )
}
