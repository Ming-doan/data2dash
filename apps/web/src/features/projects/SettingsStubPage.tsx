import IconArrowLeft from '~icons/lucide/arrow-left'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'

export default function SettingsStubPage() {
  const { t } = useI18n()

  return (
    <section class="d2d-grid border-b border-border" data-testid="settings-stub-page">
      <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
        <div class="min-w-0">
          <h1 class="m-0 text-lg font-bold tracking-tight text-text">
            {t('projects.settingsStub.title')}
          </h1>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('projects.settingsStub.description')}</p>
        </div>
        <Button
          variant="secondary"
          size="sm"
          href="/app"
          leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
        >
          {t('projects.settingsStub.back')}
        </Button>
      </div>
    </section>
  )
}
