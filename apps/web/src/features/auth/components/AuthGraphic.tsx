import { useI18n } from '../../../i18n/context'

export function AuthGraphic() {
  const { t } = useI18n()

  return (
    <div class="w-full border border-border bg-bg p-4" data-testid="auth-graphic">
      <svg
        viewBox="0 0 420 280"
        class="block h-auto w-full"
        role="img"
        aria-label={t('auth.graphic.label')}
      >
        {/* Swiss structural grid lines */}
        <g stroke="var(--d2d-border)" stroke-width="1" fill="none">
          <rect x="0.5" y="0.5" width="419" height="279" />
          <line x1="140" y1="0" x2="140" y2="280" />
          <line x1="280" y1="0" x2="280" y2="280" />
          <line x1="0" y1="94" x2="420" y2="94" />
          <line x1="0" y1="188" x2="420" y2="188" />
        </g>

        {/* Source blocks on the left column */}
        <g stroke="var(--d2d-border-strong)" stroke-width="1.2" fill="var(--d2d-surface)">
          <rect x="24" y="34" width="84" height="32" rx="1" />
          <rect x="24" y="124" width="84" height="32" rx="1" />
          <rect x="24" y="214" width="84" height="32" rx="1" />
        </g>
        <g fill="var(--d2d-text-muted)">
          <rect x="36" y="45" width="38" height="4" />
          <rect x="36" y="53" width="24" height="3" />
          <rect x="36" y="135" width="46" height="4" />
          <rect x="36" y="143" width="28" height="3" />
          <rect x="36" y="225" width="34" height="4" />
          <rect x="36" y="233" width="44" height="3" />
        </g>

        {/* Static guide connectors */}
        <g stroke="var(--d2d-border-strong)" stroke-width="1.5" fill="none">
          <path d="M 108 50 L 164 50 L 164 140 L 186 140" />
          <path d="M 108 140 L 186 140" />
          <path d="M 108 230 L 164 230 L 164 140" />
          <path d="M 234 140 L 296 140" />
        </g>

        {/* Animated data stream lines */}
        <g stroke="var(--d2d-accent)" stroke-width="2" fill="none">
          <path class="d2d-auth-flow" d="M 108 50 L 164 50 L 164 140 L 186 140" />
          <path class="d2d-auth-flow" d="M 108 140 L 186 140" />
          <path class="d2d-auth-flow" d="M 108 230 L 164 230 L 164 140" />
          <path class="d2d-auth-flow" d="M 234 140 L 296 140" />
        </g>

        {/* Central query processor cell */}
        <g>
          <rect
            x="186"
            y="112"
            width="48"
            height="56"
            rx="1"
            fill="var(--d2d-surface-elevated)"
            stroke="var(--d2d-border-strong)"
            stroke-width="1.5"
          />
          <rect x="196" y="124" width="28" height="4" fill="var(--d2d-text)" />
          <rect x="196" y="134" width="20" height="4" fill="var(--d2d-text-muted)" />
          <rect x="196" y="144" width="24" height="4" fill="var(--d2d-accent)" />
          <circle class="d2d-auth-node" cx="224" cy="120" r="3" fill="var(--d2d-accent)" />
        </g>

        {/* Dashboard output card on the right */}
        <g>
          <rect
            x="296"
            y="42"
            width="100"
            height="196"
            rx="1"
            fill="var(--d2d-surface)"
            stroke="var(--d2d-border-strong)"
            stroke-width="1.2"
          />
          <line x1="296" y1="72" x2="396" y2="72" stroke="var(--d2d-border)" stroke-width="1" />
          <rect x="308" y="54" width="44" height="5" fill="var(--d2d-text)" />
          <rect x="376" y="54" width="8" height="5" fill="var(--d2d-accent)" />

          {/* Animated chart bars */}
          <rect
            class="d2d-auth-bar"
            x="312"
            y="128"
            width="14"
            height="52"
            fill="var(--d2d-border-strong)"
          />
          <rect
            class="d2d-auth-bar d2d-auth-bar-delay-1"
            x="332"
            y="102"
            width="14"
            height="78"
            fill="var(--d2d-accent)"
          />
          <rect
            class="d2d-auth-bar d2d-auth-bar-delay-2"
            x="352"
            y="116"
            width="14"
            height="64"
            fill="var(--d2d-text)"
          />
          <rect
            class="d2d-auth-bar d2d-auth-bar-delay-1"
            x="372"
            y="92"
            width="14"
            height="88"
            fill="var(--d2d-accent)"
          />

          <line
            x1="308"
            y1="184"
            x2="386"
            y2="184"
            stroke="var(--d2d-border-strong)"
            stroke-width="1"
          />
          <rect x="308" y="198" width="52" height="4" fill="var(--d2d-text-muted)" />
          <rect x="308" y="210" width="70" height="4" fill="var(--d2d-border-strong)" />
        </g>
      </svg>
    </div>
  )
}
