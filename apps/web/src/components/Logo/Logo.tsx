import { Show } from 'solid-js'

export interface LogoProps {
  size?: number | undefined
  showWordmark?: boolean | undefined
  wordmark?: string | undefined
}

export function Logo(props: LogoProps) {
  const size = () => props.size ?? 22
  const name = () => props.wordmark ?? 'Data2Dash'

  return (
    <span class="inline-flex items-center gap-2">
      {/* The same file as the favicon. */}
      <img
        src="/favicon.svg"
        alt={props.showWordmark ? '' : name()}
        width={size()}
        height={size()}
        class="shrink-0"
      />
      <Show when={props.showWordmark}>
        <span class="font-bold tracking-tight text-text">{name()}</span>
      </Show>
    </span>
  )
}
