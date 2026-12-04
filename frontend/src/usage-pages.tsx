import { Activity as Pulse, ArrowDownToLine, ArrowUpFromLine, Box, ChevronRight, Clock3, Grid2X2, WalletCards } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { AnnualHeatmap, TrendAndShare } from './charts'
import type { MetricMode } from './charts'
import { Brand, Details, Empty, GlideSelect, Metric, ModelName, ResourceFeedback, Section } from './components'
import { api, dailyWithCost, LIVE_TPS_INTERVAL_MS, useResource, useUsageHeatmap } from './data'
import {
  asAmount, compact, countFormat, dayTitle, fullNumber, localDay, modelKey, modelName, money, moneyFormat,
  percentage, platformsFor, provider, providerShort, query, quotaWindow, resetLabel, timeLabel, tps,
} from './domain'
import type { DailyModel, PlatformFilter, QuotaBucket, QuotaStatus, SourceSnapshot, UsageBreakdown } from './domain'
import { requestStatus } from './domain'

function recorded(total: { calls: number; usage_only_records: number } | undefined) {
  return !!total && total.calls + total.usage_only_records > 0
}

export function QuotaCard({ quota, bucket, now, standalone = false }: {
  quota: QuotaStatus; bucket: QuotaBucket; now: number; standalone?: boolean
}) {
  const remaining = bucket.remaining_percent
  const reset = resetLabel(bucket.reset_at_ms, now)
  return <div className={`quota-item ${quota.platform}${standalone ? ' quota-standalone' : ''}`}>
    {standalone && <span className="quota-logo" title={provider[quota.platform]}><Brand platform={quota.platform} /></span>}
    <div className="quota-card" title={bucket.group_name ?? undefined}>
      <div className="quota-title">
        <span>{!standalone && <Brand platform={quota.platform} />}{quotaWindow(bucket)}</span>
        <strong>{percentage(remaining / 100)}</strong>
      </div>
      <div className="quota-progress" role="meter" aria-label="剩余额度" aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={remaining}><span style={{ width: `${remaining}%` }} /></div>
      <div className="quota-reset"><Clock3 size={12} />{bucket.reset_at_ms != null && reset !== '等待刷新' ? `Reset ${reset}` : reset}</div>
    </div>
  </div>
}

export function quotaOrder(buckets: QuotaBucket[]) {
  return [...buckets].sort((a, b) => (a.window_minutes ?? Infinity) - (b.window_minutes ?? Infinity))
}

function overviewBuckets(buckets: QuotaBucket[]) {
  const groups = new Map<string, QuotaBucket>()
  for (const bucket of quotaOrder(buckets)) {
    const key = String(bucket.window_minutes ?? bucket.window ?? bucket.bucket_id)
    const previous = groups.get(key)
    if (!previous || bucket.remaining_percent < previous.remaining_percent) groups.set(key, bucket)
  }
  return [...groups.values()].slice(0, 2)
}

type OverviewProps = {
  platform: PlatformFilter
  palette: string
  quotas: QuotaStatus[] | undefined
  sources: SourceSnapshot[] | undefined
  now: number
  onQuota: () => void
  onActivity: () => void
  onSources: () => void
}

export function Overview({ platform, palette, quotas, sources, now, onQuota, onActivity, onSources }: OverviewProps) {
  const [mode, setMode] = useState<MetricMode>('tokens')
  const usage = useResource(`overview:${platform}`, async () => {
    const filter = query(platform)
    const [hourly, daily] = await Promise.all([api.hourly(filter), api.daily(filter)])
    return { hourly, daily }
  }, { interval: 12_000 })
  const activity = useResource(`overview-live:${platform}`, () => api.liveSpeedSummary(query(platform)), { interval: LIVE_TPS_INTERVAL_MS })
  const requests = useResource(`overview-requests:${platform}`, () => api.requests(query(platform)), { interval: 4000 })
  const activityFeedback = {
    error: activity.error || requests.error,
    pending: activity.pending || requests.pending,
    hasData: !!activity.data || !!requests.data,
  }
  const hourly = usage.data?.hourly
  const latest = requests.data?.items ?? []
  const active = activity.data?.live ?? []
  const liveTps = platformsFor(platform).reduce<number | null>((sum, source) => {
    const speed = activity.data?.totals[source]
    return speed == null ? sum : (sum ?? 0) + speed
  }, null)
  const hasObserved = hourly?.buckets.some(bucket => bucket.coverage.some(source => source.state !== 'unobserved'))
  const cache = usage.data?.daily.totals.cache
  const quotasShown = (quotas ?? []).filter(item => platform === 'all' || item.platform === platform)
  const retained = quotasShown.some(item => item.state === 'stale')
  const sourceIssue = sources?.some(source => (platform === 'all' || source.status.platform === platform)
    && (source.status.discovery !== 'found' || ['partial', 'failed'].includes(source.status.last_sync?.state ?? '')))

  return <>
    <ResourceFeedback {...usage} hasData={!!usage.data} />
    <div className="metrics">
      <Metric label="24 h tokens" value={recorded(hourly?.totals) || hasObserved ? hourly?.totals.total_tokens : null} animated />
      <Metric label="24 h calls" value={recorded(hourly?.totals) || hasObserved ? hourly?.totals.calls : null}
        suffix=" 次" format={countFormat} animated />
      <Metric label="今日缓存命中" display={percentage(cache?.hit_rate)}
        footer={cache?.paired_records ? `缓存读取 ${compact(cache.paired_cached_input_tokens)}` : undefined} />
      <Metric label="TPS" display={`${tps(liveTps ?? 0)} tok/s`} />
    </div>
    <TrendAndShare report={hourly} mode={mode} onMode={setMode} palette={palette} />
    <div className="overview-bottom">
      <Section title="额度" className="overview-quota" action={<button type="button" className="quiet-button icon-button" aria-label="查看额度" onClick={onQuota}><ChevronRight size={16} /></button>}>
        {quotasShown.some(item => item.buckets.length) ? <div className="quota-stack">
          {quotasShown.flatMap(quota => overviewBuckets(quota.buckets).map(bucket =>
            <QuotaCard key={`${quota.platform}:${bucket.group_id}:${bucket.bucket_id}`} quota={quota} bucket={bucket} now={now} standalone />,
          ))}
        </div> : <Empty>暂无额度快照</Empty>}
        {retained && <div className="coverage-caption">显示上次有效额度</div>}
      </Section>
      <Section title="活动" className="overview-activity" action={<button type="button" className="quiet-button icon-button" aria-label="查看活动" onClick={onActivity}><ChevronRight size={16} /></button>}>
        <ResourceFeedback {...activityFeedback} />
        {!!(active.length || latest.length) ? <div className="table-scroll"><table className="table overview-table">
          <thead><tr><th>Model</th><th>Status</th><th className="numeric">TPS</th><th className="numeric">Time</th></tr></thead>
          <tbody>
            {active.slice(0, 3).map(item => <tr key={`${item.platform}:${item.session}`}>
              <td><ModelName item={item} /></td><td><span className="success">生成中</span></td>
              <td className="numeric emphasis" title={item.estimated_output_tps != null ? '按近期样本估算' : undefined}>
                {item.estimated_output_tps == null ? '—' : `${tps(item.estimated_output_tps)} tok/s`}
              </td>
              <td className="numeric muted">{timeLabel(item.observed_ms)}</td>
            </tr>)}
            {latest.slice(0, Math.max(0, 4 - active.length)).map(item => <tr key={`${item.platform}:${item.request_key}`}>
              <td><ModelName item={item} /></td><td><span className={requestStatus(item).tone}>{requestStatus(item).text}</span></td>
              <td className="numeric emphasis">{item.output_tps == null ? '—' : `${tps(item.output_tps)} tok/s`}</td>
              <td className="numeric muted">{timeLabel(item.ended_ms)}</td>
            </tr>)}
        </tbody></table></div> : !activityFeedback.pending && !activityFeedback.error && <Empty>暂无近期活动</Empty>}
      </Section>
    </div>
    {sourceIssue && <button type="button" className="quiet-button source-shortcut" onClick={onSources}>查看数据源状态 <ChevronRight size={14} /></button>}
  </>
}

function UsageMetrics({ total, input, output, onBreakdown }: {
  total: UsageBreakdown | undefined; input: string | null | undefined; output: string | null | undefined; onBreakdown: () => void
}) {
  const inputAmount = asAmount(input)
  const outputAmount = asAmount(output)
  return <div className="metrics">
    <Metric label={<button className="metric-label-button" type="button" onClick={onBreakdown}><Box size={15} />Tokens</button>}
      value={total?.total_tokens} animated />
    <Metric label="in" icon={<ArrowDownToLine size={14} />} value={inputAmount}
      prefix="US$ " format={moneyFormat(inputAmount)} animated />
    <Metric label="out" icon={<ArrowUpFromLine size={14} />} value={outputAmount}
      prefix="US$ " format={moneyFormat(outputAmount)} animated />
    <Metric label="calls" icon={<Pulse size={14} />} value={total?.calls} suffix=" 次" format={countFormat} animated />
  </div>
}

type UsageSort = 'model' | 'calls' | 'input_tokens' | 'cached_input_tokens' | 'output_tokens' | 'cost' | 'total_tokens'
const usageColumns: [UsageSort, string][] = [
  ['model', '模型'], ['calls', '调用'], ['input_tokens', '输入'], ['cached_input_tokens', '缓存读取'],
  ['output_tokens', '输出'], ['cost', '等价费用'], ['total_tokens', '总 Token'],
]

function TableHeader({ field, label, sort, descending, onSort }: {
  field: UsageSort; label: string; sort: UsageSort; descending: boolean; onSort: (key: UsageSort) => void
}) {
  return <th scope="col" className={field === 'model' ? undefined : 'numeric'}
    aria-sort={field === sort ? descending ? 'descending' : 'ascending' : undefined}>
    <button type="button" className="sort-button" onClick={() => onSort(field)}>
      {label}{field === sort && <span aria-hidden="true">{descending ? '↓' : '↑'}</span>}
    </button>
  </th>
}

export function Usage({ platform, palette, now }: { platform: PlatformFilter; palette: string; now: number }) {
  const [day, setDay] = useState<string | null>(null)
  const [model, setModel] = useState('all')
  const [showBreakdown, setShowBreakdown] = useState(false)
  const [sort, setSort] = useState<{ key: UsageSort; descending: boolean }>({ key: 'total_tokens', descending: true })
  const [animatedDateKey, setAnimatedDateKey] = useState<string>()
  const today = localDay(now)
  const selected = day ?? today
  const isToday = selected === today
  const selectedLabel = isToday ? '今天' : dayTitle(selected)
  const viewKey = `date:${platform}:${selected}`
  const heatmap = useUsageHeatmap(platform, today)
  const view = useResource(viewKey, () => dailyWithCost(platform, selected), {
    interval: isToday ? 12_000 : 30_000,
  })
  const chooseDay = useCallback((date: string) => {
    if (date === selected) return
    setAnimatedDateKey(`date:${platform}:${date}`)
    setDay(date)
  }, [platform, selected])
  const { daily, cost, costError } = view.data ?? {}
  const selectedDay = daily?.days[0]
  const totals = selectedDay && (selectedDay.coverage !== 'unobserved' || recorded(selectedDay.totals)) ? selectedDay.totals : undefined
  const models = daily?.models ?? []
  const costByKey = new Map(cost?.models.map(modelCost => [modelKey(modelCost), modelCost.api_equivalent_usd.amount]))
  const filter = models.some(item => modelKey(item) === model) ? model : 'all'
  const tableRows = (filter === 'all' ? [...models] : models.filter(item => modelKey(item) === filter)).sort((a, b) => {
    let order: number
    if (sort.key === 'model') order = modelName(a).localeCompare(modelName(b))
    else if (sort.key === 'cost') order = (asAmount(costByKey.get(modelKey(a))) ?? -1) - (asAmount(costByKey.get(modelKey(b))) ?? -1)
    else order = (a.totals[sort.key] ?? -1) - (b.totals[sort.key] ?? -1)
    return sort.descending ? -order : order
  })
  const chooseSort = (key: UsageSort) => setSort(previous => ({ key, descending: previous.key === key ? !previous.descending : key !== 'model' }))
  const animateRows = animatedDateKey === viewKey
  useEffect(() => {
    if (animatedDateKey && (!animateRows || (!view.pending && (view.error || !tableRows.length)))) {
      setAnimatedDateKey(undefined)
    }
  }, [animatedDateKey, animateRows, tableRows.length, view.error, view.pending])
  const cache = totals?.cache

  return <>
    <UsageMetrics total={totals} input={cost?.api_breakdown.input_usd}
      output={cost?.api_breakdown.output_usd} onBreakdown={() => setShowBreakdown(true)} />
    <Section className="heat-panel">
      {heatmap.data && heatmap.error && <ResourceFeedback {...heatmap} hasData />}
      <div className="heat-frame">
        <div className="heat-scroll heat-reserve" aria-hidden="true">
          <div className="heat-months" />
          <div className="heat-grid">
            {Array.from({ length: 7 }, (_, row) => <span key={row} className="heat-cell" />)}
          </div>
        </div>
        {heatmap.data ? <AnnualHeatmap days={heatmap.data.days} selected={selected} palette={palette}
          onSelect={chooseDay} /> : <ResourceFeedback {...heatmap} hasData={false} />}
      </div>
    </Section>
    <div className="usage-bottom">
      <Section className="usage-table-panel" icon={<Grid2X2 size={15} />} title={<>用量 <span className="title-separator">·</span> {selectedLabel}</>}
        action={<GlideSelect label="模型" value={filter} onChange={setModel} searchable options={[
          { value: 'all', label: '全部模型', text: '全部模型 ALL', shortLabel: 'ALL' },
          ...models.map(item => ({ value: modelKey(item), label: <ModelName item={item} />, text: `${modelName(item)} ${providerShort[item.platform]}` })),
        ]} />}>
        <ResourceFeedback {...view} hasData={!!view.data} />
        {daily && <>
          {tableRows.length ? <div className="table-scroll"><table className="table usage-table">
            <thead><tr>{usageColumns.map(([key, label]) => <TableHeader key={key} field={key} label={label}
              sort={sort.key} descending={sort.descending} onSort={chooseSort} />)}</tr></thead>
            <tbody key={selected} onAnimationEnd={animateRows ? event => {
              if (event.animationName === 'row-rise' && event.target === event.currentTarget.lastElementChild) setAnimatedDateKey(undefined)
            } : undefined}>
              {tableRows.map((item, index) => <UsageRow key={modelKey(item)} item={item}
                enterIndex={animateRows ? index : undefined} cost={costByKey.get(modelKey(item))} />)}
            </tbody></table></div> : <Empty>{selectedDay?.coverage === 'unobserved' ? '无记录' : 'No Usage'}</Empty>}
          {!!daily.totals.usage_only_records && <div className="coverage-caption">部分历史记录仅包含 Token 用量</div>}
          {costError && <div className="coverage-caption" title={costError}>费用暂不可用</div>}
        </>}
      </Section>
      <Section title="缓存命中" icon={<WalletCards size={15} />} className="cache-panel">
        <strong className="cache-number">{percentage(cache?.hit_rate)}</strong>
        <dl className="value-list">
          <div><dt>缓存读取</dt><dd>{compact(totals?.cached_input_tokens)}</dd></div>
          <div><dt>可配对输入</dt><dd>{cache?.paired_records ? compact(cache.paired_input_tokens) : '—'}</dd></div>
          <div><dt>缓存写入</dt><dd>{compact(totals?.cache_write_input_tokens)}</dd></div>
        </dl>
      </Section>
    </div>
    {showBreakdown && <Details title={`${selectedLabel}的 Token 构成`} onClose={() => setShowBreakdown(false)}>
      <dl className="value-list">
        <div><dt>总 Token</dt><dd>{fullNumber(totals?.total_tokens)}</dd></div>
        <div><dt>输入</dt><dd>{fullNumber(totals?.input_tokens)}</dd></div>
        <div><dt>缓存读取</dt><dd>{fullNumber(totals?.cached_input_tokens)}</dd></div>
        <div><dt>缓存写入</dt><dd>{fullNumber(totals?.cache_write_input_tokens)}</dd></div>
        <div><dt>输出</dt><dd>{fullNumber(totals?.output_tokens)}</dd></div>
        <div><dt>推理输出</dt><dd>{fullNumber(totals?.reasoning_output_tokens)}</dd></div>
      </dl>
    </Details>}
  </>
}

function UsageRow({ item, enterIndex, cost }: { item: DailyModel; enterIndex?: number; cost: string | null | undefined }) {
  const totals = item.totals
  return <tr className={enterIndex === undefined ? undefined : 'row-enter'}
    style={enterIndex === undefined ? undefined : { animationDelay: `${Math.min(enterIndex, 9) * 24}ms` }}>
    <td><ModelName item={item} /></td>
    <td className="numeric" title={fullNumber(totals.calls)}>{fullNumber(totals.calls)}</td>
    <td className="numeric" title={fullNumber(totals.input_tokens)}>{compact(totals.input_tokens)}</td>
    <td className="numeric" title={fullNumber(totals.cached_input_tokens)}>{compact(totals.cached_input_tokens)}</td>
    <td className="numeric" title={fullNumber(totals.output_tokens)}>{compact(totals.output_tokens)}</td>
    <td className="numeric">{money(cost)}</td>
    <td className="numeric" title={fullNumber(totals.total_tokens)}>{compact(totals.total_tokens)}</td>
  </tr>
}
