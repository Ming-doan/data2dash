import { useNavigate } from '@solidjs/router'
import {
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from 'solid-js'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, Input, Select, showToast } from '../../components'
import { type Locale, useI18n } from '../../i18n/context'
import type { ThemePreference } from '../../theme/context'
import {
  type Account,
  fetchIdentities,
  fetchProviders,
  type LoginMethods,
  type OAuthProvider,
  updateAccountSettings,
} from '../auth/api'
import { AuthAlert } from '../auth/components/AuthAlert'
import { useAuth } from '../auth/context'
import { DeleteAccountDialog } from './DeleteAccountDialog'
import { LinkedLoginsSection } from './LinkedLoginsSection'
import { SessionsSection } from './SessionsSection'

export interface PersonalSettingsTabProps {
  account: Account
  nextPath: string
  oauthError?: string | undefined
}

const MAX_DISPLAY_NAME_CHARS = 80

export function PersonalSettingsTab(props: PersonalSettingsTabProps) {
  const { t } = useI18n()
  const auth = useAuth()
  const navigate = useNavigate()

  const [displayName, setDisplayName] = createSignal(
    untrack(() => props.account.display_name ?? ''),
  )
  const [language, setLanguage] = createSignal<Locale>(untrack(() => props.account.language))
  const [theme, setTheme] = createSignal<ThemePreference>(untrack(() => props.account.theme))
  const [nameError, setNameError] = createSignal<string | undefined>()
  const [formError, setFormError] = createSignal<string | undefined>()
  const [saving, setSaving] = createSignal(false)

  const [methods, setMethods] = createSignal<LoginMethods | null>(null)
  const [providers, setProviders] = createSignal<OAuthProvider[]>([])
  const [deleteOpen, setDeleteOpen] = createSignal(false)

  createEffect(
    () => props.account,
    (account) => {
      setDisplayName(account.display_name ?? '')
      if (account.language === 'en' || account.language === 'vi') {
        setLanguage(account.language)
      }
      if (account.theme === 'system' || account.theme === 'light' || account.theme === 'dark') {
        setTheme(account.theme)
      }
    },
  )

  let activeController: AbortController | undefined
  onCleanup(() => activeController?.abort())

  const loadMethods = () => {
    activeController?.abort()
    const controller = new AbortController()
    activeController = controller
    void Promise.all([fetchIdentities(controller.signal), fetchProviders(controller.signal)])
      .then(([loadedMethods, loadedProviders]) => {
        setMethods(loadedMethods)
        setProviders(loadedProviders)
      })
      .catch(() => {
        // Keep page usable if auxiliary data cannot load.
      })
  }

  onSettled(() => {
    loadMethods()
  })

  const languageOptions = createMemo(() => [
    { value: 'en' as const, label: t('shell.language.en') },
    { value: 'vi' as const, label: t('shell.language.vi') },
  ])

  const themeOptions = createMemo(() => [
    { value: 'system' as const, label: t('shell.theme.system') },
    { value: 'light' as const, label: t('shell.theme.light') },
    { value: 'dark' as const, label: t('shell.theme.dark') },
  ])

  const handleSave = async (event: SubmitEvent) => {
    event.preventDefault()
    if (saving()) return
    setFormError(undefined)

    const trimmed = displayName().trim()
    if ([...trimmed].length > MAX_DISPLAY_NAME_CHARS) {
      setNameError(t('errors.display_name_invalid'))
      return
    }
    setNameError(undefined)

    setSaving(true)
    try {
      const updated = await updateAccountSettings({
        display_name: trimmed.length > 0 ? trimmed : null,
        language: language(),
        theme: theme(),
      })
      auth.setAuthenticatedUser(updated)
      showToast({ title: t('settings.personal.savedToast'), variant: 'ok' })
    } catch (err) {
      if (err instanceof ApiRequestError && err.code === 'display_name_invalid') {
        setNameError(translateApiError(t, err))
      } else {
        setFormError(translateApiError(t, err))
      }
    } finally {
      setSaving(false)
    }
  }

  return (
    <div class="d2d-grid border border-border" data-testid="settings-personal-tab">
      <div class="p-4">
        <h2 class="m-0 text-base font-semibold text-text">{t('settings.personal.profileTitle')}</h2>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.personal.profileDescription')}</p>

        <Show when={formError()}>
          {(message) => (
            <div class="mt-4 max-w-lg">
              <AuthAlert variant="err" message={message()} />
            </div>
          )}
        </Show>

        <form onSubmit={(e) => void handleSave(e)} class="mt-4 flex max-w-lg flex-col gap-4">
          <div class="flex flex-col gap-1">
            <span class="text-xs font-medium text-text-muted">
              {t('settings.personal.emailLabel')}
            </span>
            <span
              class="rounded-sm border border-border bg-surface px-2.5 py-2 font-mono text-sm text-text break-all"
              data-testid="settings-account-email"
            >
              {props.account.email}
            </span>
          </div>

          <Input
            id="settings-display-name"
            label={t('settings.personal.displayNameLabel')}
            placeholder={t('settings.personal.displayNamePlaceholder')}
            value={displayName()}
            error={nameError()}
            disabled={saving()}
            onChange={(value) => {
              setDisplayName(value)
              if (nameError()) setNameError(undefined)
            }}
            data-testid="settings-display-name"
          />

          <div class="grid gap-4 sm:grid-cols-2">
            <Select<Locale>
              id="settings-language"
              label={t('settings.personal.languageLabel')}
              options={languageOptions()}
              value={language()}
              onChange={setLanguage}
              disabled={saving()}
              data-testid="settings-language"
            />

            <Select<ThemePreference>
              id="settings-theme"
              label={t('settings.personal.themeLabel')}
              options={themeOptions()}
              value={theme()}
              onChange={setTheme}
              disabled={saving()}
              data-testid="settings-theme"
            />
          </div>

          <div class="flex items-center gap-2">
            <Button
              type="submit"
              variant="primary"
              size="sm"
              loading={saving()}
              data-testid="settings-personal-save"
            >
              {saving() ? t('settings.personal.saving') : t('settings.personal.save')}
            </Button>
          </div>
        </form>
      </div>

      <LinkedLoginsSection
        methods={methods()}
        providers={providers()}
        nextPath={props.nextPath}
        oauthError={props.oauthError}
        onChanged={loadMethods}
      />

      <SessionsSection />

      <div
        class="flex flex-wrap items-center justify-between gap-4 p-4"
        data-testid="settings-delete-account-section"
      >
        <div class="min-w-0 max-w-lg">
          <h3 class="m-0 text-sm font-semibold text-status-err">
            {t('settings.personal.dangerTitle')}
          </h3>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.personal.dangerDescription')}</p>
        </div>
        <Button
          variant="danger"
          size="sm"
          disabled={methods() === null}
          onClick={() => setDeleteOpen(true)}
          leadingIcon={<IconTrash2 class="size-3.5" aria-hidden="true" />}
          data-testid="delete-account-open"
        >
          {t('settings.personal.deleteAccountAction')}
        </Button>
      </div>

      <DeleteAccountDialog
        open={deleteOpen()}
        email={props.account.email}
        hasPassword={Boolean(methods()?.password)}
        onOpenChange={setDeleteOpen}
        onDeleted={() => {
          setDeleteOpen(false)
          auth.clearAccountAfterDelete()
          navigate('/login', { replace: true })
        }}
      />
    </div>
  )
}
