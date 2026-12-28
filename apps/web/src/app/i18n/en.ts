export const shellEn = {
  shell: {
    brand: 'Data2Dash',
    nav: {
      label: 'Main navigation',
      home: 'Home',
    },
    theme: {
      label: 'Theme',
      system: 'System',
      light: 'Light',
      dark: 'Dark',
    },
    language: {
      label: 'Language',
      en: 'English',
      vi: 'Vietnamese',
    },
    socket: {
      connected: 'Connected',
      connecting: 'Connecting',
      reconnecting: 'Reconnecting',
      disconnected: 'Disconnected',
    },
  },
  errorPage: {
    title: 'Something went wrong',
    description: 'The page failed to load. Try again or return home.',
    retry: 'Try again',
    goHome: 'Go home',
  },
  notFound: {
    title: 'Page not found',
    description: 'The page you requested does not exist.',
    goHome: 'Go home',
  },
  errors: {
    not_found: 'The requested item was not found.',
    method_not_allowed: 'This action is not allowed.',
    payload_too_large: 'The request is too large.',
    invalid_request: 'The request is not valid.',
    internal_error: 'The server encountered an error.',
    origin_not_allowed: 'This origin is not allowed.',
    too_many_connections: 'Too many open connections.',
    rate_limited: 'Too many requests. Try again soon.',
    database_unavailable: 'The database is currently unavailable.',
    network_error: 'Could not reach the server.',
    unknown: 'An unexpected error occurred.',
  },
} as const
