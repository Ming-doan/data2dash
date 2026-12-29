import { useNavigate } from '@solidjs/router'
import { Show } from 'solid-js'
import IconEllipsis from '~icons/lucide/ellipsis'
import IconTrash2 from '~icons/lucide/trash-2'
import { Badge, Menu, type MenuItemEntry } from '../../components'
import { seedGradient } from '../../design/seedGradient'
import { useI18n } from '../../i18n/context'
import type { Project, ProjectRole } from './api'

export interface ProjectCardProps {
  project: Project
  /** The name of its runner, which only its owner may know. */
  runnerName: string | undefined
  onRequestDelete: (project: Project) => void
}

function roleLabel(t: ReturnType<typeof useI18n>['t'], role: ProjectRole): string {
  switch (role) {
    case 'owner':
      return t('projects.roles.owner')
    case 'editor':
      return t('projects.roles.editor')
    case 'viewer':
      return t('projects.roles.viewer')
  }
}

export function ProjectCard(props: ProjectCardProps) {
  const { t, locale } = useI18n()
  const navigate = useNavigate()

  const href = () => `/projects/${props.project.id}`
  const isShared = () => props.project.role !== 'owner' || props.project.member_count > 1
  const ownerDisplay = () => props.project.owner_name?.trim() || t('projects.unnamedOwner')
  const updatedLabel = () =>
    new Intl.DateTimeFormat(locale(), { dateStyle: 'medium' }).format(
      new Date(props.project.updated_at),
    )

  const menuItems = (): MenuItemEntry[] => {
    const items: MenuItemEntry[] = [
      {
        id: 'open',
        label: t('projects.open'),
        onSelect: () => navigate(href()),
      },
    ]
    if (props.project.role === 'owner') {
      items.push(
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
      )
    }
    return items
  }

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
          <div class="min-w-0 flex-1">
            <h2 class="m-0 min-w-0 text-base font-semibold tracking-tight break-words">
              <a
                href={href()}
                class="text-text no-underline hover:text-accent-fg focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
              >
                {props.project.name}
              </a>
            </h2>
            <Show when={isShared()}>
              <div
                class="mt-1.5 flex flex-wrap items-center gap-2 text-xs text-text-muted"
                data-testid="project-card-shared"
              >
                <Badge
                  variant={props.project.role === 'owner' ? 'accent' : 'neutral'}
                  data-testid="project-card-role"
                >
                  {roleLabel(t, props.project.role)}
                </Badge>
                <Show when={props.project.role !== 'owner'}>
                  <span class="truncate" data-testid="project-card-owner">
                    {t('projects.ownerLabel', { name: ownerDisplay() })}
                  </span>
                </Show>
              </div>
            </Show>
          </div>
          <Menu
            iconOnly
            icon={<IconEllipsis class="size-4" aria-hidden="true" />}
            label={t('projects.cardMenu', { name: props.project.name })}
            variant="ghost"
            size="sm"
            placement="bottom-end"
            triggerTestId="project-card-menu"
            items={menuItems()}
          />
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-text-muted">
          <span class="min-w-0 truncate" data-testid="project-card-runner">
            <Show when={props.project.runner_id !== null} fallback={t('projects.noRunner')}>
              {props.runnerName ?? t('projects.hasRunner')}
            </Show>
          </span>
          <span>{t('projects.updatedAt', { date: updatedLabel() })}</span>
        </div>
      </div>
    </article>
  )
}
