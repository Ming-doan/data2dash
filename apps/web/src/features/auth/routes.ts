import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const LoginPage = lazy(() => import('./pages/LoginPage'))
const RegisterPage = lazy(() => import('./pages/RegisterPage'))
const CheckEmailPage = lazy(() => import('./pages/CheckEmailPage'))
const VerifyPage = lazy(() => import('./pages/VerifyPage'))
const ForgotPasswordPage = lazy(() => import('./pages/ForgotPasswordPage'))
const ResetPasswordPage = lazy(() => import('./pages/ResetPasswordPage'))

export const authRoutes = defineRoutes([
  defineRoute({
    path: '/login',
    component: LoginPage,
  }),
  defineRoute({
    path: '/register',
    component: RegisterPage,
  }),
  defineRoute({
    path: '/check-email',
    component: CheckEmailPage,
  }),
  defineRoute({
    path: '/verify',
    component: VerifyPage,
  }),
  defineRoute({
    path: '/forgot-password',
    component: ForgotPasswordPage,
  }),
  defineRoute({
    path: '/reset-password',
    component: ResetPasswordPage,
  }),
])
