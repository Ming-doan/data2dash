import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const SettingsPage = lazy(() => import('./SettingsPage'))

export const settingsRoutes = defineRoutes([
  defineRoute({
    path: '/settings',
    component: SettingsPage,
  }),
  defineRoute({
    path: '/projects/:projectId/settings',
    component: SettingsPage,
  }),
])
