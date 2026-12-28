import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const ProjectsPage = lazy(() => import('./ProjectsPage'))
const ProjectDetailPage = lazy(() => import('./ProjectDetailPage'))
const SettingsStubPage = lazy(() => import('./SettingsStubPage'))

export const projectRoutes = defineRoutes([
  defineRoute({
    path: '/',
    component: ProjectsPage,
  }),
  defineRoute({
    path: '/app',
    component: ProjectsPage,
  }),
  defineRoute({
    path: '/projects/:projectId',
    component: ProjectDetailPage,
  }),
  defineRoute({
    path: '/settings',
    component: SettingsStubPage,
  }),
])
