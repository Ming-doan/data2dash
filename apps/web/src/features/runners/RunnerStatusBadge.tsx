import { Badge, type BadgeVariant } from '../../components'
import { useI18n } from '../../i18n/context'
import type { RunnerStatus } from './api'
import { statusLabel } from './statusLabel'

const VARIANTS: Record<RunnerStatus, BadgeVariant> = {
  not_paired: 'neutral',
  online: 'ok',
  offline: 'warn',
  update_needed: 'err',
}

export function RunnerStatusBadge(props: { status: RunnerStatus }) {
  const { t } = useI18n()
  return (
    <Badge
      variant={VARIANTS[props.status]}
      dot
      data-state={props.status}
      data-testid="runner-status"
    >
      {statusLabel(t, props.status)}
    </Badge>
  )
}
