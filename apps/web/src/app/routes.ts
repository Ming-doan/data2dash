import { createRouter, defineRoute, defineRoutes, type RouterHistory } from '@solidjs/router'
import { lazy } from 'solid-js'
import { homeRoutes } from '../features/home/routes'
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
  ...homeRoutes,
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
