import { Show } from 'solid-js'

export function RequiredMark(props: { required: boolean | undefined }) {
  return (
    <Show when={props.required}>
      <span class="text-accent-fg" aria-hidden="true">
        *
      </span>
    </Show>
  )
}
