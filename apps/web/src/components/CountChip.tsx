import { Show } from 'solid-js'

export function CountChip(props: { value: string | number | undefined }) {
  return (
    <Show when={props.value !== undefined}>
      <span class="rounded-xs border border-border bg-bg px-1.5 font-mono text-xs text-text-muted">
        {props.value}
      </span>
    </Show>
  )
}
