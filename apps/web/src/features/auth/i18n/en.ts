export const authEn = {
  auth: {
    actions: {
      logIn: 'Log in',
      loggingIn: 'Logging in...',
      register: 'Create account',
      registering: 'Sending link...',
      resend: 'Resend confirmation email',
      resending: 'Sending...',
      verify: 'Set password and log in',
      verifying: 'Setting password...',
      sendReset: 'Send reset link',
      sendingReset: 'Sending link...',
      resetPassword: 'Save new password',
      resettingPassword: 'Saving...',
      logout: 'Log out',
      continueApp: 'Continue to Data2Dash',
      backToLogin: 'Back to log in',
      showPassword: 'Show password',
      hidePassword: 'Hide password',
    },
    fields: {
      emailLabel: 'Email address',
      emailPlaceholder: 'ada@example.com',
      emailRule: 'Use ASCII letters before the @ sign. International domain names work.',
      passwordLabel: 'Password',
      newPasswordLabel: 'New password',
      confirmPasswordLabel: 'Confirm password',
      passwordRule: 'Use at least 10 characters.',
    },
    validation: {
      emailRequired: 'Enter your email address.',
      emailInvalid: 'Enter a valid email address.',
      passwordRequired: 'Enter your password.',
      confirmRequired: 'Enter your password again.',
      passwordMismatch: 'The two passwords do not match.',
    },
    oauth: {
      divider: 'Or continue with',
      google: 'Continue with Google',
      github: 'Continue with GitHub',
    },
    login: {
      title: 'Log in',
      subtitle: 'Sign in to your Data2Dash account.',
      forgotLink: 'Forgot password?',
      noAccount: 'New to Data2Dash?',
      registerLink: 'Create an account',
      sessionExpired: 'Your session has expired. Please log in again.',
      alreadySignedIn: 'Signed in as {{ email }}.',
    },
    register: {
      title: 'Create an account',
      subtitle:
        'Enter your email address. You will choose your password after confirming your email.',
      hasAccount: 'Already have an account?',
      loginLink: 'Log in',
    },
    checkEmail: {
      registerTitle: 'Check your email',
      registerBody:
        'If this address can create a new account, we sent a confirmation link to {{ email }}. Open the link to choose your password.',
      registerBodyGeneric:
        'We sent a confirmation link if this address can create a new account. Open the link in your email to choose your password.',
      registerHint:
        'If an account already exists for this address, we sent a reminder to log in instead.',
      resendSuccess: 'If your account is waiting for confirmation, a new email is on its way.',
      resetTitle: 'Check your email',
      resetBody: 'If an account exists for {{ email }}, we sent a password reset link.',
      resetBodyGeneric:
        'If an account exists for that email address, we sent a password reset link.',
      tryAnother: 'Try another email address',
    },
    verify: {
      title: 'Choose your password',
      subtitle:
        'Your email confirmation link is ready. Set a password to finish creating your account.',
      missingTokenTitle: 'Invalid confirmation link',
      missingTokenBody:
        'This confirmation link is incomplete or invalid. Request a new one from the registration page.',
      requestNew: 'Request a new link',
      successTitle: 'Email confirmed',
      successBody: 'You are now signed in as {{ email }}.',
      notYouHint: 'Not your account? Log out right away.',
    },
    forgot: {
      title: 'Forgot password',
      subtitle: 'Enter your email address and we will send you a link to set a new password.',
    },
    reset: {
      title: 'Set a new password',
      subtitle: 'Choose a new password for your Data2Dash account.',
      missingTokenTitle: 'Invalid reset link',
      missingTokenBody: 'This password reset link is incomplete or invalid. Ask for a new one.',
      requestNew: 'Request a new reset link',
      successTitle: 'Password updated',
      successBody:
        'Your password has been changed and earlier sessions were signed out. Log in with your new password.',
    },
    graphic: {
      label: 'Data flow illustration',
      tagline: 'Connect data sources. Ask questions. Build clear dashboards.',
      caption: 'Swiss-grid analytics workspace',
    },
    account: {
      signedInAs: 'Signed in as',
      guestPrompt: 'Sign in or create an account to access your workspace.',
    },
  },
} as const
