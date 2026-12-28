import type { RouterHistory } from '@solidjs/router'
import { Errored } from 'solid-js'
import type { LiveSocketOptions } from '../api/ws'
import { LiveSocketProvider } from '../api/wsContext'
import { AuthProvider } from '../features/auth/context'
import { I18nProvider } from '../i18n/context'
import { ThemeProvider } from '../theme/context'
import { OuterErrorPage } from './OuterErrorPage'
import { createAppRouter } from './routes'

export interface AppProps {
  history?: RouterHistory | undefined
  liveSocketOptions?: LiveSocketOptions | undefined
  autoConnectSocket?: boolean | undefined
}

export function App(props: AppProps) {
  const Router = createAppRouter(props.history)

  return (
    <ThemeProvider>
      <I18nProvider>
        <Errored fallback={(_err, reset) => <OuterErrorPage onReset={reset} />}>
          <LiveSocketProvider
            options={props.liveSocketOptions}
            autoConnect={props.autoConnectSocket}
          >
            <AuthProvider>
              <Router />
            </AuthProvider>
          </LiveSocketProvider>
        </Errored>
      </I18nProvider>
    </ThemeProvider>
  )
}
