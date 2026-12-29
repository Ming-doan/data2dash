import { createRouter, defineRoute, defineRoutes, type RouterHistory } from '@solidjs/router'
import { lazy } from 'solid-js'
import { authRoutes } from '../features/auth/routes'
import { projectRoutes } from '../features/projects/routes'
import { settingsRoutes } from '../features/settings/routes'
import { sourceRoutes } from '../features/sources/routes'
import { AppLayout } from './AppLayout'
import { NotFoundPage } from './NotFoundPage'

const devUiRoutes = import.meta.env.DEV
  ? defineRoutes([
      defineRoute({
        path: '/dev/ui',
        component: lazy(() => import('../features/dev-ui/DevUiPage')),
      }),
    ])
  : []

const shellRoutes = defineRoutes([
  ...projectRoutes,
  ...sourceRoutes,
  ...settingsRoutes,
  ...authRoutes,
  ...devUiRoutes,
  defineRoute({
    path: '*rest',
    component: NotFoundPage,
  }),
])

export const routes = defineRoutes([
  defineRoute({
    component: AppLayout,
    children: shellRoutes,
  }),
])

export function createAppRouter(history?: RouterHistory) {
  return createRouter(history ? { routes, history } : { routes })
}
