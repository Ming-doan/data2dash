import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const HomePage = lazy(() => import('./HomePage'))

export const homeRoutes = defineRoutes([
  defineRoute({
    path: '/app',
    component: HomePage,
  }),
])
