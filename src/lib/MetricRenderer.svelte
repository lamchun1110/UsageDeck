<script lang="ts">
  import { t } from './i18n.svelte';
  import { usageSourceNote, type ProviderCatalogIndex } from './metrics';
  import QuotaMetric from './QuotaMetric.svelte';
  import StatusMetric from './StatusMetric.svelte';
  import UsageMetric from './UsageMetric.svelte';
  import UsageTrend from './UsageTrend.svelte';
  import ValueMetric from './ValueMetric.svelte';
  import type { AppSettings, MetricLayout, ProviderSnapshot, QuotaHistorySample } from './types';

  interface Props {
    layout: MetricLayout;
    snapshot: ProviderSnapshot;
    settings: AppSettings;
    now: number;
    catalog: ProviderCatalogIndex;
    quotaHistory?: QuotaHistorySample[];
    onSettingsChange: (settings: AppSettings) => void;
  }
  let { layout, snapshot, settings, now, catalog, quotaHistory, onSettingsChange }: Props =
    $props();
  const definition = $derived(catalog.metric(layout.id));
  const quota = $derived.by(() => {
    const source = definition?.source;
    if (source?.kind !== 'quota' && source?.kind !== 'quotaOrValue') return undefined;
    return snapshot.quotas.find((item) => item.id === source.sourceId);
  });
  const quotaHistoryValues = $derived.by(() => {
    if (quotaHistory === undefined || quota === undefined) return undefined;
    const series = quotaHistory
      .filter((sample) => sample.quotaId === quota.id)
      .map((sample) => sample.usedPercent);
    return series.length >= 2 ? series : undefined;
  });
  const isSessionWindow = $derived(
    (definition?.source.kind === 'quota' || definition?.source.kind === 'quotaOrValue') &&
      definition.source.sessionWindow,
  );
  const period = $derived.by(() => {
    if (definition?.source.kind !== 'usage') return null;
    if (definition.source.period === 'today') return snapshot.usage.today;
    if (definition.source.period === 'yesterday') return snapshot.usage.yesterday;
    return snapshot.usage.last30Days;
  });
  const valueMetric = $derived.by(() => {
    const source = definition?.source;
    if (source?.kind !== 'value' && source?.kind !== 'quotaOrValue') return null;
    return snapshot.valueMetrics.find((item) => item.id === source.sourceId) ?? null;
  });
  const statusMetric = $derived.by(() => {
    const source = definition?.source;
    if (source?.kind !== 'status') return null;
    return snapshot.statusMetrics.find((item) => item.id === source.sourceId) ?? null;
  });
  const resolvedUsageSourceNote = $derived(usageSourceNote(catalog, snapshot));
</script>

{#if (definition?.source.kind === 'quota' || definition?.source.kind === 'quotaOrValue') && quota}
  <QuotaMetric
    {quota}
    {now}
    usageDisplay={settings.usageDisplay}
    resetDisplay={settings.resetDisplay}
    timeFormat={settings.timeFormat}
    alwaysShowPacing={settings.alwaysShowPacing}
    {isSessionWindow}
    history={quotaHistoryValues}
    onToggleUsage={() =>
      onSettingsChange({
        ...settings,
        usageDisplay: settings.usageDisplay === 'used' ? 'left' : 'used',
      })}
    onToggleReset={() =>
      onSettingsChange({
        ...settings,
        resetDisplay: settings.resetDisplay === 'countdown' ? 'exact' : 'countdown',
      })}
  />
{:else if definition?.source.kind === 'quotaOrValue' && valueMetric}
  <ValueMetric
    label={definition.label}
    metric={valueMetric}
    {now}
    resetDisplay={settings.resetDisplay}
    timeFormat={settings.timeFormat}
    providerId={snapshot.providerId}
    resetMetric={definition.source.sourceId === 'rateLimitResets'}
  />
{:else if definition?.source.kind === 'quota' || definition?.source.kind === 'quotaOrValue'}
  <section
    class="metric metric--no-data"
    aria-label={t('quota.sectionAria', { label: definition.label })}
  >
    <div class="metric__heading"><h2>{definition.label}</h2></div>
    <div class="meter-shell" aria-hidden="true">
      <div class="meter"></div>
    </div>
    <div class="metric__reading">
      {#if snapshot.quotas.length > 0 && snapshot.warnings.length > 0}
        <span
          >{t('quota.windowUnavailable', {
            provider: catalog.displayName(snapshot.providerId),
          })}</span
        >
      {:else}
        <span>{t('quota.noData')}</span><span>{t('quota.resetUnavailable')}</span>
      {/if}
    </div>
  </section>
{:else if definition?.source.kind === 'trend'}
  <UsageTrend daily={snapshot.usage.daily} sourceNote={resolvedUsageSourceNote} />
{:else if definition?.source.kind === 'status'}
  <StatusMetric label={definition.label} metric={statusMetric} />
{:else if definition?.source.kind === 'usage'}
  <UsageMetric label={definition.label} {period} />
{:else if definition?.source.kind === 'value'}
  <ValueMetric
    label={definition.label}
    metric={valueMetric}
    {now}
    resetDisplay={settings.resetDisplay}
    timeFormat={settings.timeFormat}
    providerId={snapshot.providerId}
    resetMetric={definition.source.sourceId === 'rateLimitResets'}
  />
{/if}
