import IconCpu from '~icons/lucide/cpu'
import { EmptyState } from '../../components'
import { useI18n } from '../../i18n/context'

export function RunnerSettingsTab() {
  const { t } = useI18n()

  return (
    <div class="d2d-grid border border-border" data-testid="settings-runner-tab">
      <div class="p-4">
        <h2 class="m-0 text-base font-semibold text-text">{t('settings.runner.title')}</h2>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.runner.description')}</p>
      </div>
      <div class="p-4">
        <EmptyState
          icon={<IconCpu class="size-4" aria-hidden="true" />}
          title={t('settings.runner.description')}
          description={t('settings.runner.detail')}
        />
      </div>
    </div>
  )
}
