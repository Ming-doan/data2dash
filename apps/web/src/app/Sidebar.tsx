import { useNavigate } from '@solidjs/router'
import { createEffect, createMemo, createSignal, onCleanup, Show } from 'solid-js'
import IconDatabase from '~icons/lucide/database'
import IconFolder from '~icons/lucide/folder'
import IconFolderKanban from '~icons/lucide/folder-kanban'
import IconLayoutDashboard from '~icons/lucide/layout-dashboard'
import IconLayoutGrid from '~icons/lucide/layout-grid'
import IconLogOut from '~icons/lucide/log-out'
import IconPanelLeftClose from '~icons/lucide/panel-left-close'
import IconPanelLeftOpen from '~icons/lucide/panel-left-open'
import IconSettings from '~icons/lucide/settings'
import IconUser from '~icons/lucide/user'
import { IconButton, Logo, Menu, type MenuItemEntry, Tooltip } from '../components'
import type { Account } from '../features/auth/api'
import { listProjects, type Project } from '../features/projects/api'
import { projectsRevision } from '../features/projects/projectEvents'
import { useI18n } from '../i18n/context'

const SIDEBAR_STORAGE_KEY = 'd2d.sidebar.collapsed'
const PROJECT_PATH_RE =
  /^\/projects\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:\/|$)/i

function readInitialCollapsed(): boolean {
  if (typeof window === 'undefined') return false
  try {
    const stored = window.localStorage.getItem(SIDEBAR_STORAGE_KEY)
    if (stored === 'true') return true
    if (stored === 'false') return false
  } catch {
    // Ignore storage errors when access is restricted.
  }
  return window.innerWidth < 768
}

function persistCollapsed(collapsed: boolean): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(SIDEBAR_STORAGE_KEY, collapsed ? 'true' : 'false')
  } catch {
    // Ignore storage errors when access is restricted.
  }
}

export interface SidebarProps {
  pathname: string
  account: Account
  onLogout: () => Promise<void>
}

export function Sidebar(props: SidebarProps) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const [collapsed, setCollapsed] = createSignal(readInitialCollapsed())
  const [projects, setProjects] = createSignal<Project[]>([])

  let activeController: AbortController | undefined
  onCleanup(() => activeController?.abort())

  createEffect(
    () => ({ userId: props.account.id, rev: projectsRevision() }),
    () => {
      activeController?.abort()
      const controller = new AbortController()
      activeController = controller
      void listProjects(controller.signal)
        .then((rows) => setProjects(rows))
        .catch(() => {
          // Keep existing list on transient errors or aborts.
        })
    },
  )

  const toggleCollapsed = () => {
    const next = !collapsed()
    setCollapsed(next)
    persistCollapsed(next)
  }

  const activeProjectId = createMemo(() => PROJECT_PATH_RE.exec(props.pathname)?.[1] ?? null)
  const activeProject = createMemo(
    () => projects().find((project) => project.id === activeProjectId()) ?? null,
  )

  const dashboardsHref = createMemo(() => {
    const id = activeProjectId()
    return id ? `/projects/${id}` : '/app'
  })

  const dashboardsActive = createMemo(() => {
    const id = activeProjectId()
    return id ? props.pathname === `/projects/${id}` : props.pathname === '/app'
  })

  const sourcesHref = createMemo(() => {
    const id = activeProjectId()
    return id ? `/projects/${id}/sources` : undefined
  })

  const sourcesActive = createMemo(() => {
    const id = activeProjectId()
    return id ? /^\/projects\/[^/]+\/sources(\/|$)/.test(props.pathname) : false
  })

  const settingsHref = createMemo(() => {
    const id = activeProjectId()
    return id ? `/projects/${id}/settings` : '/settings'
  })

  const accountLabel = createMemo(() => {
    const name = props.account.display_name?.trim()
    return name && name.length > 0 ? name : props.account.email
  })

  const switcherItems = createMemo((): MenuItemEntry[] => {
    const items: MenuItemEntry[] = [
      {
        id: 'all-projects',
        label: t('shell.sidebar.allProjects'),
        icon: <IconLayoutGrid class="size-3.5" aria-hidden="true" />,
        onSelect: () => navigate('/app'),
      },
    ]
    const list = projects()
    if (list.length > 0) {
      items.push({ type: 'separator', id: 'sep-projects' })
      for (const project of list) {
        items.push({
          id: project.id,
          label: project.name,
          icon: <IconFolder class="size-3.5" aria-hidden="true" />,
          onSelect: () => navigate(`/projects/${project.id}`),
        })
      }
    }
    return items
  })

  const accountItems = createMemo((): MenuItemEntry[] => [
    {
      id: 'settings',
      label: t('shell.sidebar.settings'),
      icon: <IconSettings class="size-3.5" aria-hidden="true" />,
      onSelect: () => navigate(settingsHref()),
    },
    { type: 'separator', id: 'sep-account' },
    {
      id: 'logout',
      label: t('shell.sidebar.logout'),
      icon: <IconLogOut class="size-3.5" aria-hidden="true" />,
      danger: true,
      onSelect: () => void props.onLogout(),
    },
  ])

  const navLinkClass = (active: boolean) =>
    [
      'flex min-w-0 items-center gap-2.5 rounded-sm px-2.5 py-2 text-sm font-medium no-underline transition-colors -outline-offset-2',
      active
        ? 'bg-surface text-text font-semibold border border-border'
        : 'text-text-muted border border-transparent hover:bg-surface-hover hover:text-text',
    ].join(' ')

  return (
    <aside
      data-testid="sidebar"
      data-collapsed={collapsed() ? 'true' : 'false'}
      aria-label={t('shell.sidebar.label')}
      class={[
        'flex shrink-0 flex-col border-r border-border bg-bg transition-[width] duration-150',
        collapsed() ? 'w-12' : 'w-56',
      ]}
    >
      <Show
        when={collapsed()}
        fallback={
          <div class="flex min-h-11 items-center justify-between gap-2 border-b border-border px-3 py-2">
            <a
              href="/app"
              class="flex min-w-0 items-center text-text no-underline -outline-offset-2"
              data-testid="sidebar-logo"
            >
              <Logo showWordmark wordmark={t('shell.brand')} />
            </a>
            <IconButton
              label={t('shell.sidebar.collapse')}
              tooltipPlacement="right"
              variant="ghost"
              size="sm"
              icon={<IconPanelLeftClose class="size-4" aria-hidden="true" />}
              onClick={toggleCollapsed}
              data-testid="sidebar-toggle"
            />
          </div>
        }
      >
        <div class="flex flex-col border-b border-border">
          <Tooltip
            content={t('shell.brand')}
            placement="right"
            renderTrigger={(triggerProps) => (
              <a
                {...triggerProps}
                href="/app"
                aria-label={t('shell.brand')}
                class="flex h-11 w-full items-center justify-center border-b border-border text-text no-underline hover:bg-surface-hover -outline-offset-2"
                data-testid="sidebar-logo"
              >
                <Logo />
              </a>
            )}
          />
          <div class="flex h-10 items-center justify-center">
            <IconButton
              label={t('shell.sidebar.expand')}
              tooltipPlacement="right"
              variant="ghost"
              size="sm"
              icon={<IconPanelLeftOpen class="size-4" aria-hidden="true" />}
              onClick={toggleCollapsed}
              data-testid="sidebar-toggle"
            />
          </div>
        </div>
      </Show>

      <div class="border-b border-border p-1.5">
        <Show
          when={collapsed()}
          fallback={
            <Menu
              icon={<IconFolderKanban class="size-3.5 shrink-0" aria-hidden="true" />}
              label={activeProject()?.name ?? t('shell.sidebar.allProjects')}
              placement="bottom-start"
              variant="secondary"
              size="sm"
              triggerClass="w-full justify-between"
              triggerTestId="sidebar-project-switcher"
              data-testid="sidebar-project-switcher-menu"
              items={switcherItems()}
            />
          }
        >
          <div class="flex justify-center">
            <Menu
              iconOnly
              icon={<IconFolderKanban class="size-4" aria-hidden="true" />}
              label={activeProject()?.name ?? t('shell.sidebar.projectSwitcher')}
              tooltipPlacement="right"
              placement="right-start"
              variant="ghost"
              size="sm"
              triggerTestId="sidebar-project-switcher"
              data-testid="sidebar-project-switcher-menu"
              items={switcherItems()}
            />
          </div>
        </Show>
      </div>

      <nav class="flex flex-1 flex-col gap-1 p-1.5" aria-label={t('shell.sidebar.navLabel')}>
        <Show
          when={collapsed()}
          fallback={
            <>
              <a
                href={dashboardsHref()}
                aria-current={dashboardsActive() ? 'page' : undefined}
                class={navLinkClass(dashboardsActive())}
                data-testid="sidebar-nav-dashboards"
              >
                <IconLayoutDashboard class="size-4 shrink-0" aria-hidden="true" />
                <span class="truncate">{t('shell.sidebar.dashboards')}</span>
              </a>
              <Show
                when={sourcesHref()}
                fallback={
                  <button
                    type="button"
                    disabled
                    aria-disabled="true"
                    title={t('shell.sidebar.sourcesDisabled')}
                    class="flex min-w-0 cursor-not-allowed items-center gap-2.5 rounded-sm border border-transparent px-2.5 py-2 text-left text-sm font-medium text-text-muted opacity-45"
                    data-testid="sidebar-nav-sources"
                  >
                    <IconDatabase class="size-4 shrink-0" aria-hidden="true" />
                    <span class="truncate">{t('shell.sidebar.sources')}</span>
                  </button>
                }
              >
                {(href) => (
                  <a
                    href={href()}
                    aria-current={sourcesActive() ? 'page' : undefined}
                    class={navLinkClass(sourcesActive())}
                    data-testid="sidebar-nav-sources"
                  >
                    <IconDatabase class="size-4 shrink-0" aria-hidden="true" />
                    <span class="truncate">{t('shell.sidebar.sources')}</span>
                  </a>
                )}
              </Show>
            </>
          }
        >
          <div class="flex flex-col items-center gap-1">
            <IconButton
              href={dashboardsHref()}
              label={t('shell.sidebar.dashboards')}
              tooltipPlacement="right"
              variant={dashboardsActive() ? 'secondary' : 'ghost'}
              size="sm"
              icon={<IconLayoutDashboard class="size-4" aria-hidden="true" />}
              data-testid="sidebar-nav-dashboards"
            />
            <IconButton
              href={sourcesHref()}
              disabled={!activeProjectId()}
              label={
                activeProjectId() ? t('shell.sidebar.sources') : t('shell.sidebar.sourcesDisabled')
              }
              tooltipPlacement="right"
              variant={sourcesActive() ? 'secondary' : 'ghost'}
              size="sm"
              icon={<IconDatabase class="size-4" aria-hidden="true" />}
              data-testid="sidebar-nav-sources"
            />
          </div>
        </Show>
      </nav>

      <div class="border-t border-border p-1.5">
        <Show
          when={collapsed()}
          fallback={
            <Menu
              icon={<IconUser class="size-3.5 shrink-0" aria-hidden="true" />}
              label={accountLabel()}
              placement="top-start"
              variant="ghost"
              size="sm"
              triggerClass="w-full justify-between"
              triggerTestId="sidebar-account-menu"
              data-testid="sidebar-account-dropdown"
              items={accountItems()}
            />
          }
        >
          <div class="flex justify-center">
            <Menu
              iconOnly
              icon={<IconUser class="size-4" aria-hidden="true" />}
              label={`${t('shell.sidebar.accountMenu')} (${accountLabel()})`}
              tooltipPlacement="right"
              placement="right-end"
              variant="ghost"
              size="sm"
              triggerTestId="sidebar-account-menu"
              data-testid="sidebar-account-dropdown"
              items={accountItems()}
            />
          </div>
        </Show>
      </div>
    </aside>
  )
}
