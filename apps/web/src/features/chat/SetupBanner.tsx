import { Show } from 'solid-js'
import IconAlertTriangle from '~icons/lucide/alert-triangle'
import IconDatabase from '~icons/lucide/database'
import IconKeyRound from '~icons/lucide/key-round'
import IconServerOff from '~icons/lucide/server-off'
import { Button, EmptyState } from '../../components'
import { useI18n } from '../../i18n/context'
import type { RunnerAgent } from '../runners/agentApi'

export interface SetupBannerProps {
  projectId: string
  hasRunner: boolean
  runnerOnline: boolean
  sourcesCount: number
  agent?: RunnerAgent | undefined
}

export function SetupBanner(props: SetupBannerProps) {
  const { t } = useI18n()

  const blocker = () => {
    if (!props.hasRunner) {
      return {
        testId: 'setup-no-runner',
        icon: <IconServerOff class="size-4" />,
        title: t('chat.setup.noRunnerTitle'),
        description: t('chat.setup.noRunnerBody'),
        actionLabel: t('chat.setup.noRunnerAction'),
        href: `/projects/${props.projectId}/settings?tab=project`,
      }
    }
    if (!props.runnerOnline) {
      return {
        testId: 'setup-offline-runner',
        icon: <IconAlertTriangle class="size-4" />,
        title: t('chat.setup.offlineRunnerTitle'),
        description: t('chat.setup.offlineRunnerBody'),
        actionLabel: t('chat.setup.offlineRunnerAction'),
        href: '/settings?tab=runners',
      }
    }
    if (props.agent && props.agent.state !== 'ready') {
      return {
        testId: 'setup-no-ai-login',
        icon: <IconKeyRound class="size-4" />,
        title: t('chat.setup.noAiTitle'),
        description: t('chat.setup.noAiBody'),
        actionLabel: t('chat.setup.noAiAction'),
        href: '/settings?tab=runners',
      }
    }
    if (props.sourcesCount === 0) {
      return {
        testId: 'setup-no-source',
        icon: <IconDatabase class="size-4" />,
        title: t('chat.setup.noSourceTitle'),
        description: t('chat.setup.noSourceBody'),
        actionLabel: t('chat.setup.noSourceAction'),
        href: `/projects/${props.projectId}/sources/new`,
      }
    }
    return null
  }

  return (
    <Show when={blocker()}>
      {(item) => (
        <EmptyState
          data-testid={item().testId}
          icon={item().icon}
          title={item().title}
          description={item().description}
          action={
            <Button size="sm" variant="primary" href={item().href}>
              {item().actionLabel}
            </Button>
          }
        />
      )}
    </Show>
  )
}
