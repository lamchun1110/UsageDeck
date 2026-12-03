<script lang="ts">
  import Icon from './Icon.svelte';
  import {
    formatLimit,
    formatReset,
    isFreshSessionWindow,
    paceTooltip,
    projectPace,
  } from './pacing';
  import { formatMetricNumber } from './metricFormat';
  import { sparklinePoints } from './sparkline';
  import { t } from './i18n.svelte';
  import type { QuotaWindow } from './types';

  interface Props {
    quota: QuotaWindow;
    now: number;
    usageDisplay: 'used' | 'left';
    resetDisplay: 'countdown' | 'exact';
    timeFormat: 'system' | 'twelveHour' | 'twentyFourHour';
    alwaysShowPacing: boolean;
    isSessionWindow?: boolean;
    history?: number[];
    onToggleUsage: () => void;
    onToggleReset: () => void;
  }

  let {
    quota,
    now,
    usageDisplay,
    resetDisplay,
    timeFormat,
    alwaysShowPacing,
    isSessionWindow = false,
    history,
    onToggleUsage,
    onToggleReset,
  }: Props = $props();
  // A non-finite percent (a provider regression) must not leak into the
  // reading, aria values, or the fill style; clamp cannot catch NaN, so it is
  // filtered before anything downstream consumes it.
  const used = $derived(
    Number.isFinite(quota.usedPercent) ? Math.min(100, Math.max(0, quota.usedPercent)) : 0,
  );
  const remaining = $derived(Math.max(0, 100 - used));
  const countUnit = $derived(quota.unit?.trim() || t('quota.requests'));
  const usedWord = $derived(t('quota.used'));
  const leftWord = $derived(t('quota.left'));
  const estimateNote = $derived(quota.sourceNote?.trim() || t('quota.estimateNote'));
  const reading = $derived.by(() => {
    if (quota.format === 'count' && quota.usedValue !== null && quota.limitValue !== null) {
      const value =
        usageDisplay === 'left' ? Math.max(0, quota.limitValue - quota.usedValue) : quota.usedValue;
      return `${formatMetricNumber(value, 'count', 'row')} ${countUnit} ${usageDisplay === 'used' ? usedWord : leftWord}`;
    }
    if (quota.format === 'dollars' && quota.usedValue !== null) {
      if (usageDisplay === 'left' && quota.limitValue !== null) {
        return `${formatMetricNumber(Math.max(0, quota.limitValue - quota.usedValue), 'dollars', 'full')} ${leftWord}`;
      }
      return `${formatMetricNumber(quota.usedValue, 'dollars', 'full')} ${t('quota.spent')}`;
    }
    return `${(usageDisplay === 'used' ? used : remaining).toFixed(0)}% ${
      usageDisplay === 'used' ? usedWord : leftWord
    }`;
  });
  const readingTooltip = $derived.by(() => {
    if (quota.format === 'count' && quota.usedValue !== null && quota.limitValue !== null) {
      const opposite =
        usageDisplay === 'left' ? quota.usedValue : Math.max(0, quota.limitValue - quota.usedValue);
      return `${formatMetricNumber(opposite, 'count', 'full')} ${countUnit} ${usageDisplay === 'left' ? usedWord : leftWord}`;
    }
    if (quota.format === 'dollars' && quota.usedValue !== null) {
      if (usageDisplay === 'left')
        return `${formatMetricNumber(quota.usedValue, 'dollars', 'full')} ${t('quota.spent')}`;
      if (quota.limitValue !== null)
        return `${formatMetricNumber(Math.max(0, quota.limitValue - quota.usedValue), 'dollars', 'full')} ${leftWord}`;
      return null;
    }
    return usageDisplay === 'left'
      ? `${used.toFixed(0)}% ${usedWord}`
      : `${remaining.toFixed(0)}% ${leftWord}`;
  });
  const fillPercent = $derived.by(() => {
    if (
      quota.format === 'dollars' &&
      quota.usedValue !== null &&
      quota.limitValue !== null &&
      quota.limitValue > 0
    ) {
      const displayed =
        usageDisplay === 'left' ? Math.max(0, quota.limitValue - quota.usedValue) : quota.usedValue;
      return Math.min(
        100,
        Math.max(0, ((Math.round(displayed * 100) / 100) * 100) / quota.limitValue),
      );
    }
    return Math.min(100, Math.max(0, Math.round(usageDisplay === 'used' ? used : remaining)));
  });
  const freshSession = $derived(isFreshSessionWindow(quota, now, isSessionWindow));
  const pace = $derived(projectPace(quota, now));
  const paceDetail = $derived(paceTooltip(pace));
  const roundedUsed = $derived(Math.round(used));
  const severity = $derived(
    pace.severity === 'level'
      ? roundedUsed >= 90
        ? 'critical'
        : roundedUsed >= 80
          ? 'warning'
          : 'normal'
      : pace.severity === 'healthy'
        ? 'normal'
        : pace.severity === 'close'
          ? 'warning'
          : 'critical',
  );
  const showPace = $derived(
    pace.severity === 'close' ||
      pace.severity === 'runningOut' ||
      pace.severity === 'spent' ||
      (alwaysShowPacing && pace.severity === 'healthy'),
  );
  const paceLabel = $derived.by(() => {
    if (pace.severity === 'spent') return t('quota.limitReached');
    if (pace.severity === 'runningOut')
      return pace.runOutAt === null
        ? null
        : formatLimit(pace.runOutAt, now, resetDisplay, timeFormat);
    if (pace.projectedUsedPercent === null) return null;
    const left = Math.max(0, 100 - pace.projectedUsedPercent);
    return pace.severity === 'close'
      ? t('quota.spare', { percent: Math.max(1, Math.round(left)) })
      : paceDetail;
  });
  const paceTickPercent = $derived(
    pace.evenPacePercent === null
      ? null
      : usageDisplay === 'left'
        ? 100 - pace.evenPacePercent
        : pace.evenPacePercent,
  );
  const resetTooltip = $derived(
    quota.resetsAt
      ? formatReset(
          quota.resetsAt,
          now,
          resetDisplay === 'countdown' ? 'exact' : 'countdown',
          timeFormat,
        )
      : null,
  );
</script>

<section class="metric" aria-label={t('quota.sectionAria', { label: quota.label })}>
  <div class="metric__heading">
    <h2>
      {quota.label}
      {#if quota.sourceNote && !quota.estimated}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard focus reveals the source tooltip.) -->
        <span
          class="metric-estimate"
          data-tooltip={quota.sourceNote}
          aria-label={quota.sourceNote}
          role="img"
          tabindex="0"
        >
          <Icon name="about" size={11} strokeWidth={1.9} />
        </span>
      {/if}
      {#if quota.estimated}
        <span
          class="metric-estimate"
          data-tooltip={estimateNote}
          aria-label={t('quota.estimated')}
          role="img"><Icon name="about" size={11} strokeWidth={1.9} /></span
        >
      {/if}
    </h2>
    {#if showPace}
      {#if pace.severity === 'spent' || pace.severity === 'runningOut'}
        {#if pace.severity === 'runningOut' && paceLabel}
          <button
            type="button"
            class="pace-warning"
            data-tooltip={paceDetail ?? undefined}
            aria-label={paceLabel}
            onclick={onToggleReset}
            ><span class="pace-warning__icon"
              ><Icon name="flame-filled" size={11} strokeWidth={1.8} /></span
            >{paceLabel}</button
          >
        {:else}
          <span
            class="pace-warning"
            data-tooltip={paceDetail ?? undefined}
            aria-label={pace.severity === 'spent'
              ? t('quota.limitReached')
              : t('quota.willReachLimit')}
            ><span class="pace-warning__icon"
              ><Icon name="flame-filled" size={11} strokeWidth={1.8} /></span
            >{paceLabel ?? ''}</span
          >
        {/if}
      {:else if paceLabel}
        <span data-tooltip={pace.severity === 'close' ? (paceDetail ?? undefined) : undefined}
          >{paceLabel}</span
        >
      {/if}
    {/if}
  </div>

  <div class="meter-shell" data-tooltip={paceDetail ?? undefined}>
    <div
      class="meter meter--{severity}"
      role="progressbar"
      aria-label={t('quota.usedAria', { label: quota.label })}
      aria-valuemin="0"
      aria-valuemax="100"
      aria-valuenow={used}
    >
      <span
        class="meter__fill"
        class:meter__fill--visible={fillPercent > 0}
        style={`--fill-percent: ${fillPercent}%`}
      ></span>
    </div>
    {#if showPace && paceTickPercent !== null}
      <span
        class="meter__pace"
        style={`--pace-percent: ${Math.min(100, Math.max(0, paceTickPercent))}%`}
        aria-hidden="true"
      ></span>
    {/if}
  </div>

  <div class="metric__reading">
    <button type="button" data-tooltip={readingTooltip ?? undefined} onclick={onToggleUsage}>
      {reading}
    </button>
    {#if freshSession}
      <span data-tooltip={t('quota.sessionHint')}>{t('quota.notStarted')}</span>
    {:else}
      <button type="button" data-tooltip={resetTooltip ?? undefined} onclick={onToggleReset}>
        {formatReset(quota.resetsAt, now, resetDisplay, timeFormat)}
      </button>
    {/if}
    {#if history && history.length >= 2}
      <span
        class="metric__sparkline"
        data-tooltip={t('quota.historyTooltip', { days: history.length })}
        aria-hidden="true"
      >
        <svg viewBox="0 0 56 16" preserveAspectRatio="none">
          <polyline points={sparklinePoints(history)} />
        </svg>
      </span>
    {/if}
  </div>
</section>

<style>
  :global {
    .metric__heading .pace-warning {
      display: inline-flex;
      align-items: center;
      gap: 3px;
      margin: 0;
      padding: 0;
      border: 0;
      color: var(--secondary);
      background: transparent;
      font: inherit;
      font-size: 13px;
      line-height: 17px;
    }

    .metric__heading h2 {
      position: relative;
    }

    .metric__heading .metric-estimate {
      position: static;
      display: inline-flex;
      margin-left: 3px;
      color: var(--secondary);
      vertical-align: -1px;
    }

    .metric__heading .pace-warning__icon {
      color: var(--meter-critical);
    }

    .meter__fill {
      position: absolute;
      inset: 0 auto 0 0;
      width: 0;
      border-radius: inherit;
      background: linear-gradient(
        90deg,
        color-mix(in srgb, var(--card-accent, var(--meter-fill)) 66%, transparent),
        var(--card-accent, var(--meter-fill))
      );
      transition:
        width var(--motion-switch),
        background-color var(--motion-switch);
    }

    .meter__fill--visible {
      width: max(5px, var(--fill-percent));
    }

    .meter--warning .meter__fill {
      background: linear-gradient(
        90deg,
        color-mix(in srgb, var(--meter-warning) 66%, transparent),
        var(--meter-warning)
      );
    }

    .meter--critical .meter__fill {
      background: linear-gradient(
        90deg,
        color-mix(in srgb, var(--meter-critical) 66%, transparent),
        var(--meter-critical)
      );
      box-shadow: 0 0 8px color-mix(in srgb, var(--meter-critical) 38%, transparent);
    }

    .meter__pace {
      position: absolute;
      top: -2px;
      left: clamp(1px, var(--pace-percent), calc(100% - 1px));
      width: 2px;
      height: 9px;
      border-radius: 2px;
      background: var(--secondary);
      transform: translateX(-1px);
    }

    .metric__reading strong {
      color: var(--text);
      font-weight: 450;
    }

    .metric__reading .metric__sparkline {
      display: inline-flex;
      width: 56px;
      height: 16px;
      color: var(--secondary);
    }

    .metric__reading .metric__sparkline svg {
      width: 100%;
      height: 100%;
    }

    .metric__reading .metric__sparkline polyline {
      fill: none;
      stroke: currentColor;
      stroke-width: 1.25;
      stroke-linecap: round;
      stroke-linejoin: round;
      vector-effect: non-scaling-stroke;
      opacity: 0.85;
    }

    .metric__reading button {
      padding: 0;
      border: 0;
      border-radius: 6px;
      color: inherit;
      background: none;
      cursor: pointer;
      transition:
        color 120ms ease,
        background-color 120ms ease;
    }

    .metric__reading button:first-child {
      color: var(--text);
      font-weight: 500;
    }

    .metric__reading button:hover,
    .metric__reading button:focus-visible {
      background: var(--button-hover);
      box-shadow: 0 0 0 3px var(--button-hover);
    }
  }
</style>
