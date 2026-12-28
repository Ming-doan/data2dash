import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import '../auth.css'
import { AuthGraphic } from './AuthGraphic'

export interface AuthLayoutProps {
  title: string
  subtitle?: string | undefined
  'data-testid'?: string | undefined
  children: JSX.Element
}

export function AuthLayout(props: AuthLayoutProps) {
  const { t } = useI18n()

  return (
    <section
      class="d2d-grid d2d-auth-split border-b border-border"
      data-testid={props['data-testid']}
    >
      <div class="flex flex-col justify-center px-6 py-8 sm:px-10 lg:px-14">
        <div class="mx-auto flex w-full max-w-sm flex-col gap-5">
          <header class="flex flex-col gap-1.5">
            <h1 class="m-0 text-lg font-bold tracking-tight text-text">{props.title}</h1>
            <Show when={props.subtitle}>
              {(subtitle) => <p class="m-0 text-sm text-text-muted">{subtitle()}</p>}
            </Show>
          </header>
          {props.children}
        </div>
      </div>

      <aside
        class="d2d-auth-graphic-panel flex-col justify-between gap-8 !bg-surface p-8 lg:p-12"
        data-testid="auth-graphic-panel"
      >
        <div class="flex items-start gap-3">
          <img
            src="/data2dash-logo.svg"
            alt=""
            width={40}
            height={40}
            class="size-10 shrink-0"
            data-testid="auth-logo"
          />
          <div class="flex min-w-0 flex-col gap-1">
            <span class="text-base font-bold tracking-tight text-text">{t('shell.brand')}</span>
            <p class="m-0 text-sm text-text-muted">{t('auth.graphic.tagline')}</p>
          </div>
        </div>

        <AuthGraphic />

        <div class="border-t border-border pt-4 text-xs font-mono uppercase tracking-wider text-text-muted">
          {t('auth.graphic.caption')}
        </div>
      </aside>
    </section>
  )
}
