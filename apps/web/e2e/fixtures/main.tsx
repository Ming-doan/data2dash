import { render } from '@solidjs/web'
import '../../src/styles/theme.css'
import { App } from '../../src/app/App'
import { ToastRegion } from '../../src/components'
import { I18nProvider } from '../../src/i18n/context'
import { ThemeProvider } from '../../src/theme/context'
import { FieldsCase } from './cases/fields'
import { ListsCase } from './cases/lists'
import { OverlaysCase } from './cases/overlays'
import { PanelCase } from './cases/panel'
import { TableCase } from './cases/table'

const CASES = {
  fields: FieldsCase,
  lists: ListsCase,
  overlays: OverlaysCase,
  panel: PanelCase,
  table: TableCase,
}

const name = new URLSearchParams(window.location.search).get('case') ?? ''
const root = document.getElementById('root') as HTMLElement

if (name === 'app-error') {
  // A router that cannot read the address fails outside every page of the app.
  const history = {
    get: (): never => {
      throw new Error('broken on purpose')
    },
  }
  render(() => <App history={history as never} autoConnectSocket={false} />, root)
} else {
  const Case = CASES[name as keyof typeof CASES]
  render(
    () => (
      <ThemeProvider>
        <I18nProvider>
          <Case />
          <ToastRegion />
        </I18nProvider>
      </ThemeProvider>
    ),
    root,
  )
}
