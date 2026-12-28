import { For, Match, Switch } from 'solid-js'

export type SkeletonVariant = 'text' | 'rect' | 'card'

export interface SkeletonProps {
  variant?: SkeletonVariant | undefined
  lines?: number | undefined
  width?: string | undefined
  height?: string | undefined
  class?: string | undefined
}

/** A placeholder while data loads. It is hidden from screen readers: the caller says "loading". */
export function Skeleton(props: SkeletonProps) {
  const lines = () => Array.from({ length: props.lines ?? 3 }, (_, index) => index)

  return (
    <Switch
      fallback={
        <div class={['flex w-full flex-col gap-2', props.class]} aria-hidden="true">
          <For each={lines()}>
            {(line) => (
              <div
                class={[
                  'd2d-pulse h-3.5 rounded-xs',
                  line === lines().length - 1 ? 'w-3/4' : 'w-full',
                ]}
              />
            )}
          </For>
        </div>
      }
    >
      <Match when={props.variant === 'card'}>
        <div
          class={['flex flex-col gap-3 rounded-sm border border-border p-4', props.class]}
          aria-hidden="true"
        >
          <div class="d2d-pulse h-24 w-full rounded-xs" />
          <div class="d2d-pulse h-4 w-2/3 rounded-xs" />
          <div class="d2d-pulse h-3 w-1/2 rounded-xs" />
        </div>
      </Match>
      <Match when={props.variant === 'rect'}>
        <div
          style={{ width: props.width ?? '100%', height: props.height ?? '2.25rem' }}
          class={['d2d-pulse rounded-xs', props.class]}
          aria-hidden="true"
        />
      </Match>
    </Switch>
  )
}
