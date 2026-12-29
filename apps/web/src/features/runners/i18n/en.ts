export const runnersEn = {
  runners: {
    title: 'Runners',
    description:
      'A runner works on your own machine. It keeps your passwords and runs your AI program.',
    add: 'Add runner',
    cancel: 'Cancel',
    retry: 'Try again',
    loadError: 'Could not load your runners. {{ reason }}',
    nameLabel: 'Runner name',
    emptyTitle: 'No runner yet',
    emptyDescription:
      'Add a runner to connect your machine. It takes a few minutes and needs Docker.',
    copyCommand: 'Copy command',
    copied: 'Copied',
    copyFailed: 'Could not copy. Select the text and copy it.',
    renamedToast: 'Runner renamed',
    revokedToast: 'Runner revoked',
    addDialog: {
      title: 'Add runner',
      description: 'Name the machine, so that you know it later.',
      confirm: 'Show the code',
      defaultName: 'My computer',
    },
    renameDialog: {
      title: 'Rename runner',
      description: 'Only the name in this app changes.',
      confirm: 'Save name',
    },
    revoke: {
      title: 'Revoke {{ name }}?',
      description:
        'It is disconnected at once and can never come back. Its data stays on its machine.',
      projects: 'These projects use it and lose their runner and its sources:',
      noProjects: 'No project uses it.',
      confirm: 'Revoke runner',
    },
    status: {
      notPaired: 'Not paired',
      online: 'Connected',
      offline: 'Offline',
      updateNeeded: 'Update needed',
    },
    row: {
      version: 'Version',
      lastSeen: 'Last seen',
      projects: 'Used by',
      fingerprint: 'Fingerprint',
      now: 'Now',
      never: 'Never',
      unknown: '—',
      noProjects: 'No project',
      connect: 'Connect',
      rename: 'Rename',
      revoke: 'Revoke',
    },
    banner: {
      offlineTitle: '{{ name }} is offline',
      offlineStep: 'Check that the machine is on and Docker runs. Then start the runner:',
      offlineElse:
        'If it does not connect, read its log. If its setup did not finish, run the installer again.',
      updateTitle: '{{ name }} must be updated',
      updateStep: 'Run this on its machine:',
      twiceTitle: '{{ name }} is connected twice',
      twiceStep:
        'Two programs use a copy of its data. Stop one. If you do not know the other one, revoke the runner.',
    },
    guide: {
      title: 'Connect your machine',
      needs:
        'You need Docker, 2 CPU cores, 4 GB of memory, 10 GB of disk, and an account or API key of an AI provider.',
      getDocker: 'Get Docker',
      close: 'Close the guide',
      stepInstall: '1. Run the installer on your machine',
      stepWait: '2. Wait for the connection',
      shellTab: 'Linux / macOS',
      powershellTab: 'Windows PowerShell',
      readScript: 'Read the script first',
      checksum: 'Checksum',
      noImage:
        'This server offers no runner image, so the installer stops. Its operator has to set D2D_RUNNER_IMAGE.',
      typeCode: 'The terminal asks for this pairing code. It is shown only now.',
      copyCode: 'Copy pairing code',
      codeValid: 'Works once, until {{ time }}.',
      waiting: 'Waiting for your runner. Answer the questions in the terminal.',
      codeRefused:
        'Terminal says the code is wrong, used or too old? Check what you typed, or get a new code and enter that.',
      newCode: 'Get a new code',
      expired:
        'This code has expired. Get a new code and type it in the terminal. The terminal asks again.',
      paired:
        'Paired. Finish the sign-in in the terminal. This page shows Connected when the runner starts.',
      pairedStopped: 'If the setup stopped, run the installer again. The pairing is kept.',
      pairedByOther:
        'If your terminal says that the code is wrong or used, somebody else used it. Revoke this runner and add a new one.',
      compareFingerprint: 'The terminal must show the same fingerprint:',
      connected: '{{ name }} is connected.',
      removed: 'This runner was removed. Add a new one.',
      done: 'Done',
    },
    agent: {
      title: 'AI program',
      program: 'Program',
      version: 'Version',
      method: 'Sign-in',
      endsAt: 'Sign-in ends',
      noEndDate: 'No end date',
      loadError: 'Could not check the AI program. {{ reason }}',
      methods: {
        claudePlan: 'Claude plan',
        console: 'Anthropic Console account',
        anthropicKey: 'Anthropic API key',
        openaiKey: 'OpenAI API key',
        chatgpt: 'ChatGPT plan',
        provider: 'Another provider',
        azure: 'Azure OpenAI',
      },
      state: {
        ready: 'Ready to use.',
        notSetUp: 'No AI program is set up yet. Run this on the runner’s machine:',
        notInstalled: 'The AI program is not installed. Run this on the runner’s machine:',
        outdated:
          'The AI program is too old. Version {{ minimum }} or newer is needed. Run this on the runner’s machine:',
        notLoggedIn: 'The AI program is not signed in. Run this on the runner’s machine:',
        otherLogin:
          'The AI program is signed in another way than the chosen one. Run this on the runner’s machine:',
        notSupported:
          'This AI program cannot be used yet. To choose another one, run this on the runner’s machine:',
        unknown: 'The runner could not check the AI program. Read its log on the runner’s machine:',
      },
    },
    loginEnds: {
      text: 'Your Claude sign-in ends around {{ date }}. Run this on the runner’s machine before then:',
      loadError: 'Could not check your AI sign-in. {{ reason }}',
    },
    signIn: {
      title: 'What the terminal asks next',
      intro: 'Choose an AI program and a sign-in. Have this ready:',
      claudePlan: 'Claude plan',
      claudePlanPrepare:
        'Your Claude account. Open the link in any browser and paste the code that it shows into the terminal.',
      console: 'Anthropic Console account',
      consolePrepare: 'The same steps with your Console account. It is billed as API use.',
      anthropicKey: 'Anthropic API key',
      anthropicKeyPrepare: 'The key. It stays hidden while you paste it.',
      openaiKey: 'OpenAI API key (recommended)',
      openaiKeyPrepare: 'The key. It stays hidden while you paste it.',
      chatgpt: 'ChatGPT plan with a device code (beta)',
      chatgptPrepare:
        'First switch on device code login in the security settings of ChatGPT, or ask your workspace admin. The code works for 15 minutes.',
      provider: 'Another provider (Responses API)',
      providerPrepare: 'Its address, an API key and the model name.',
      azure: 'Azure OpenAI',
      azurePrepare: 'The resource address, an API key and the deployment name.',
      again: 'To sign in again, or in another way, run this on the machine:',
    },
    commands: {
      title: 'Manage your runner',
      description: 'Run these on its machine. All data is kept, unless you use --prune.',
      status: 'Shows the runner, its connection and its sign-in.',
      stop: 'Stops the runner. All data stays.',
      start: 'Starts it again, without a new login or pairing.',
      login: 'Signs in again or in another way.',
      update: 'Changes to the runner version of this server.',
      prune:
        'Deletes the container and its data and revokes the runner. It asks for the name first.',
    },
    select: {
      none: 'No runner',
      empty: 'No runners yet',
      unknown: 'Runners not loaded',
      connect: 'Connect a runner',
    },
    project: {
      none: 'This project has no runner.',
      choose: 'Choose one in the project settings',
    },
  },
} as const
