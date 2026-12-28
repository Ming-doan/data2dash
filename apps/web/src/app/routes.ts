import { createRouter, defineRoute, defineRoutes, type RouterHistory } from '@solidjs/router'
import { homeRoutes } from '../features/home/routes'
import { AppLayout } from './AppLayout'
import { NotFoundPage } from './NotFoundPage'

const shellRoutes = defineRoutes([
  ...homeRoutes,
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
