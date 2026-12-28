import { For } from 'solid-js'
import IconDatabase from '~icons/lucide/database'
import {
  Badge,
  type BadgeVariant,
  Button,
  EmptyState,
  Skeleton,
  showToast,
  type ToastVariant,
  Tooltip,
} from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

export function FeedbackSection() {
  const { t } = useI18n()

  const badges = (): [BadgeVariant, string][] => [
    ['neutral', t('devUi.badges.neutral')],
    ['accent', t('devUi.badges.accent')],
    ['ok', t('devUi.badges.ok')],
    ['warn', t('devUi.badges.warn')],
    ['err', t('devUi.badges.err')],
    ['info', t('devUi.badges.info')],
  ]

  const toasts = (): [ToastVariant, string][] => [
    ['info', t('devUi.toasts.info')],
    ['ok', t('devUi.toasts.ok')],
    ['warn', t('devUi.toasts.warn')],
    ['err', t('devUi.toasts.err')],
  ]

  return (
    <Section title={t('devUi.sections.feedback')}>
      <Cell title={t('devUi.labels.badges')}>
        <div class="flex flex-wrap gap-2">
          <For each={badges()}>
            {([variant, label]) => (
              <Badge variant={variant} dot={variant !== 'accent'}>
                {label}
              </Badge>
            )}
          </For>
        </div>
        <div class="max-w-48">
          <Badge>{t('devUi.labels.longValue')}</Badge>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.tooltipAndToast')}>
        <Tooltip
          content={t('devUi.labels.tooltipContent')}
          renderTrigger={(triggerProps) => (
            <Button {...triggerProps} data-testid="dev-tooltip-trigger">
              {t('devUi.labels.tooltipTrigger')}
            </Button>
          )}
        />
        <div class="flex flex-wrap gap-2">
          <For each={toasts()}>
            {([variant, title]) => (
              <Button
                size="sm"
                data-testid={`dev-toast-${variant}`}
                onClick={() =>
                  showToast({ title, description: t('devUi.labels.toastDescription'), variant })
                }
              >
                {variant}
              </Button>
            )}
          </For>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.skeletons')}>
        <Skeleton variant="text" lines={3} />
        <Skeleton variant="rect" height="2rem" />
        <Skeleton variant="card" class="w-full" />
      </Cell>

      <Cell title={t('devUi.labels.emptyStates')}>
        <EmptyState
          icon={<IconDatabase class="size-4" />}
          title={t('devUi.labels.emptyTitle')}
          description={t('devUi.labels.emptyDesc')}
          action={
            <Button variant="primary" size="sm">
              {t('devUi.labels.newDashboard')}
            </Button>
          }
        />
        <EmptyState title={t('devUi.labels.longValue')} />
      </Cell>
    </Section>
  )
}
