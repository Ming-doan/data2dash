import { useNavigate } from '@solidjs/router'
import IconEllipsis from '~icons/lucide/ellipsis'
import IconTrash2 from '~icons/lucide/trash-2'
import { Menu } from '../../components'
import { seedGradient } from '../../design/seedGradient'
import { useI18n } from '../../i18n/context'
import type { Project } from './api'

export interface ProjectCardProps {
  project: Project
  onRequestDelete: (project: Project) => void
}

export function ProjectCard(props: ProjectCardProps) {
  const { t, locale } = useI18n()
  const navigate = useNavigate()

  const href = () => `/projects/${props.project.id}`
  const updatedLabel = () =>
    new Intl.DateTimeFormat(locale(), { dateStyle: 'medium' }).format(
      new Date(props.project.updated_at),
    )

  return (
    <article class="flex min-w-0 flex-col" data-testid="project-card">
      <div
        class="h-24 w-full border-b border-border"
        data-testid="project-card-gradient"
        data-gradient-seed={props.project.gradient_seed}
        style={{ 'background-image': seedGradient(props.project.gradient_seed) }}
        aria-hidden="true"
      />
      <div class="flex flex-1 flex-col justify-between gap-4 p-4">
        <div class="flex items-start justify-between gap-2">
          <h2 class="m-0 min-w-0 flex-1 text-base font-semibold tracking-tight break-words">
            <a
              href={href()}
              class="text-text no-underline hover:text-accent-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
            >
              {props.project.name}
            </a>
          </h2>
          <Menu
            iconOnly
            icon={<IconEllipsis class="size-4" aria-hidden="true" />}
            label={t('projects.cardMenu', { name: props.project.name })}
            variant="ghost"
            size="sm"
            placement="bottom-end"
            triggerTestId="project-card-menu"
            items={[
              {
                id: 'open',
                label: t('projects.open'),
                onSelect: () => navigate(href()),
              },
              {
                type: 'separator',
                id: 'sep',
              },
              {
                id: 'delete',
                label: t('projects.delete'),
                icon: <IconTrash2 class="size-3.5" aria-hidden="true" />,
                danger: true,
                onSelect: () => props.onRequestDelete(props.project),
              },
            ]}
          />
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-text-muted">
          <span>{t('projects.noRunner')}</span>
          <span>{t('projects.updatedAt', { date: updatedLabel() })}</span>
        </div>
      </div>
    </article>
  )
}
