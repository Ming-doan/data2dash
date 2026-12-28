import { TopBar } from '../components'
import { useI18n } from '../i18n/context'
import { ErrorPage, type ErrorPageProps } from './ErrorPage'

/** The error page for a failure outside the router, with the back control and the logo. */
export function OuterErrorPage(props: ErrorPageProps) {
  const { t } = useI18n()

  return (
    <div class="d2d-shell">
      <TopBar
        back={{ label: t('shell.back'), onClick: () => window.location.assign('/app') }}
        wordmark={t('shell.brand')}
      />
      <main class="min-w-0">
        <ErrorPage onReset={props.onReset} />
      </main>
    </div>
  )
}
