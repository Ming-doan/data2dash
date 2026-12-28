import { Badge } from '../../components'
import { useI18n } from '../../i18n/context'
import { ButtonsSection } from './sections/ButtonsSection'
import { DataSection } from './sections/DataSection'
import { FeedbackSection } from './sections/FeedbackSection'
import { FormsSection } from './sections/FormsSection'
import { NavigationSection } from './sections/NavigationSection'
import { OverlaysSection } from './sections/OverlaysSection'
import { StepFormSection } from './sections/StepFormSection'
import { TokensSection } from './sections/TokensSection'

export default function DevUiPage() {
  const { t } = useI18n()

  return (
    <div data-testid="dev-ui-page">
      <div class="border-b border-border px-4 py-5">
        <div class="flex flex-wrap items-center gap-3">
          <h1 class="m-0 text-lg font-bold tracking-tight text-text">{t('devUi.title')}</h1>
          <Badge variant="accent">{t('devUi.devBadge')}</Badge>
        </div>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('devUi.subtitle')}</p>
      </div>

      <TokensSection />
      <ButtonsSection />
      <FormsSection />
      <FeedbackSection />
      <NavigationSection />
      <OverlaysSection />
      <StepFormSection />
      <DataSection />
    </div>
  )
}
