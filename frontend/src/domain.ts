export type Platform = 'codex' | 'antigravity'
export type PlatformFilter = Platform | 'all'
export type Theme = 'light' | 'dark' | 'system'
export type DashboardFont = 'system' | 'pingfang' | 'songti' | 'inter' | 'helvetica' | 'georgia' | 'comic_sans'

export const platforms: Platform[] = ['codex', 'antigravity']
export const platformsFor = (filter: PlatformFilter): Platform[] => filter === 'all' ? platforms : [filter]
export const provider = { codex: 'OpenAI Codex', antigravity: 'Antigravity' }
export const providerShort = { codex: 'GPT', antigravity: 'Agy' }

export interface Preferences {
  theme: Theme
  chart_palette: string
  font: DashboardFont
  visible_platforms: PlatformFilter
  menu_bar: 'both' | 'fastest'
}

export const defaultPreferences: Preferences = {
  theme: 'system', chart_palette: 'default', font: 'system', visible_platforms: 'all', menu_bar: 'both',
}

export interface Query {
  timezone: string
  end_ms: number
  platform?: Platform
  model?: string
}

export const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'

export function query(platform: PlatformFilter, end = Date.now(), model?: string): Query {
  return { timezone, end_ms: end, platform: platform === 'all' ? undefined : platform, model }
}

export type Coverage = 'unobserved' | 'partial' | 'observed'

export interface UsageTotals {
  calls: number
  usage_only_records: number
  total_tokens: number
  missing_token_records: number
}

export interface UsageBreakdown extends UsageTotals {
  input_tokens: number | null
  cached_input_tokens: number | null
  cache_write_input_tokens: number | null
  output_tokens: number | null
  reasoning_output_tokens: number | null
  cache: { paired_input_tokens: number; paired_cached_input_tokens: number; paired_records: number; hit_rate: number | null }
}

export interface ModelIdentity { platform: Platform; model: string }
export interface DailyModel extends ModelIdentity { totals: UsageBreakdown }

export interface Daily {
  start_ms: number
  end_ms: number
  days: { date: string; coverage: Coverage; totals: UsageBreakdown }[]
  totals: UsageBreakdown
  models: DailyModel[]
}

export interface HeatDay { date: string; coverage: Coverage; totals: UsageTotals }
export interface Heatmap { days: HeatDay[] }
export interface HourlyModel extends ModelIdentity { totals: UsageTotals; hourly: UsageTotals[] }
export interface Hourly {
  totals: UsageTotals
  models: HourlyModel[]
  buckets: { start_ms: number; end_ms: number; coverage: { platform: Platform; state: Coverage }[] }[]
}

export interface CostEstimate {
  amount: string | null
  priced: { records: number }
  unpriced: Record<string, { records: number }>
}

export interface CostSummary { api_equivalent_usd: CostEstimate; reference_credits: CostEstimate }
export interface Rate {
  tier: string
  source: string
  uncached_input_per_million: string
  cached_input_per_million: string
  output_per_million: string
}

export interface ModelCost extends ModelIdentity, CostSummary {
  api_model: string | null
  api_rates: Rate[]
  credit_rate: Rate | null
}

export interface CostReport {
  rate_catalog: string
  api_equivalent_usd: CostEstimate
  api_breakdown: { input_usd: string | null; output_usd: string | null }
  platforms: (CostSummary & { platform: Platform; credit_unit: string })[]
  models: ModelCost[]
}

export interface QuotaBucket {
  group_id: string
  group_name: string | null
  bucket_id: string
  window: string | null
  window_minutes: number | null
  remaining_percent: number
  reset_at_ms: number | null
}

export interface QuotaStatus {
  platform: Platform
  source: string
  state: 'never_refreshed' | 'refreshing' | 'fresh' | 'stale' | 'unavailable'
  last_success_ms: number | null
  buckets: QuotaBucket[]
  error: string | null
}

export interface CurrentAccount { kind: string; email: string | null }

export interface RequestCursor { platform: Platform; request_key: string; ended_ms: number }
export interface RequestItem extends ModelIdentity {
  session: string
  request_key: string
  ended_ms: number
  outcome: string | null
  output_tokens: number | null
  duration_ms: number | null
  output_tps: number | null
  failure_kind: string | null
}

export interface Requests {
  start_ms: number
  end_ms: number
  items: RequestItem[]
  next_cursor: RequestCursor | null
}

export interface RequestDetail {
  request: RequestItem
  start_ms: number | null
  timing_basis: string | null
  input_tokens: number | null
  cached_input_tokens: number | null
  reasoning_output_tokens: number | null
  first_token_ms: number | null
  stream_ms: number | null
  stream_output_tps: number | null
}

export interface LiveSpeed extends ModelIdentity {
  session: string
  started_ms: number
  observed_ms: number
  estimated_output_tps: number | null
  reference: 'session' | 'model' | 'platform' | null
  reference_samples: number
}

export interface LiveSpeedSummary {
  live: LiveSpeed[]
  totals: Record<Platform, number | null>
}

export interface LiveSession extends ModelIdentity {
  session: string
  phase: 'generating' | 'tools' | 'idle' | 'unknown'
  observed_ms: number
}
export interface SpeedPoint {
  start_ms: number
  end_ms: number
  completed_tps: number | null
  estimated_tps: number | null
}

export interface Activity {
  live: LiveSpeed[]
  sessions: LiveSession[]
  series: SpeedPoint[]
}

export interface HealthHour {
  start_ms: number
  end_ms: number
  successes: number
  failures: number
  canceled: number
  unknown: number
  failure_kinds: Record<string, number>
}
export interface ModelHealth extends ModelIdentity {
  calls: number
  success_rate: number | null
  avg_latency_ms: number | null
  avg_output_tps: number | null
  hourly: HealthHour[]
}
export interface Health { models: ModelHealth[] }

type Discovery = 'found' | 'not_found' | 'unavailable'
export interface SourceProgress { started_ms: number; initial_import: boolean; processed: number; failed: number }
export interface SourceSync {
  state: 'succeeded' | 'partial' | 'failed' | 'not_found'
  started_ms: number
  finished_ms: number
  stats: {
    scanned: number; unchanged: number; failed: number; rows_changed: number;
    malformed_records: number; oversized_records: number; missing_timestamps: number; errors: string[]
  }
}
export interface SourceSnapshot {
  status: {
    platform: Platform
    discovery: Discovery
    locations: { path: string; discovery: Discovery; error: string | null }[]
    coverage: { first_observed_ms: number; last_observed_ms: number; observed_records: number } | null
    last_success_ms: number | null
    last_sync: SourceSync | null
  }
  syncing: boolean
  progress: SourceProgress | null
}

export const modelKey = (item: ModelIdentity) => `${item.platform}:${item.model}`
export const requestKey = (item: RequestItem) => `${item.platform}:${item.request_key}`
export const modelName = (item: ModelIdentity) => item.model === 'unknown' ? '未知模型' : item.model

export type DashboardNumberFormat = Intl.NumberFormatOptions & { notation?: 'compact' | 'standard' }
export const countFormat: DashboardNumberFormat = { maximumFractionDigits: 0 }
export const compactFormat: DashboardNumberFormat = { notation: 'compact', maximumFractionDigits: 2 }
export const moneyFormat = (value: number | null): DashboardNumberFormat => ({
  minimumFractionDigits: 2, maximumFractionDigits: value != null && value > 0 && value < 0.01 ? 6 : 2,
})
const shortNumber = new Intl.NumberFormat('en-US', compactFormat)
const integer = new Intl.NumberFormat('en-US', countFormat)
const percent = new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 })

export const fullNumber = (n: number | null | undefined) => n == null ? '—' : integer.format(n)
export const compact = (n: number | null | undefined) => n == null ? '—' : shortNumber.format(n)
export const asAmount = (value: string | null | undefined) => value == null ? null : Number(value)
export const money = (value: string | null | undefined) => {
  const amount = asAmount(value)
  return amount == null ? '—' : `US$ ${new Intl.NumberFormat('en-US', moneyFormat(amount)).format(amount)}`
}
export const percentage = (n: number | null | undefined) => n == null ? '—' : percent.format(n)
export const tps = (n: number | null | undefined) => n == null || !Number.isFinite(n) ? '—' : integer.format(Math.trunc(n))
export const duration = (ms: number | null | undefined) => ms == null ? '—' : ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`

const shortTime = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', timeZone: timezone })
const secondTime = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', second: '2-digit', timeZone: timezone })
const calendarDate = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeZone: timezone })
const localIso = new Intl.DateTimeFormat('en-CA', { year: 'numeric', month: '2-digit', day: '2-digit', timeZone: timezone })
const dayLabel = new Intl.DateTimeFormat('zh-CN', { month: 'long', day: 'numeric', timeZone: 'UTC' })

export const timeLabel = (value: number) => shortTime.format(value)
export const secondsLabel = (value: number) => secondTime.format(value)
export const calendarLabel = (value: number) => calendarDate.format(value)
export const localDay = (value = Date.now()) => {
  const parts = localIso.formatToParts(value)
  return ['year', 'month', 'day'].map(type => parts.find(part => part.type === type)?.value).join('-')
}
export const dayTitle = (date: string) => dayLabel.format(new Date(`${date}T00:00:00Z`))

export function resetLabel(resetAt: number | null, now: number) {
  if (resetAt == null) return '暂无重置时间'
  const totalMinutes = Math.ceil((resetAt - now) / 60_000)
  if (totalMinutes <= 0) return '等待刷新'
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor(totalMinutes / 60) % 24
  const minutes = totalMinutes % 60
  return [days && `${days}d`, hours && `${hours}h`, minutes && `${minutes}m`].filter(Boolean).join(' ')
}

export function quotaWindow(bucket: QuotaBucket) {
  const minutes = bucket.window_minutes
  if (minutes === 10_080) return 'Week'
  if (minutes != null) return minutes % 60 === 0 ? `${minutes / 60} h` : `${minutes} min`
  return bucket.window ?? bucket.group_name ?? '额度'
}

export function countUnpriced(estimate?: CostEstimate) {
  return Object.values(estimate?.unpriced ?? {}).reduce((total, value) => total + value.records, 0)
}

export const costGapNames: Record<string, string> = {
  missing_api_rate: '缺少公开费率', missing_credit_rate: '缺少 credits 费率',
  no_public_credit_conversion: '无公开换算规则', incomplete_token_breakdown: 'Token 明细不完整',
  unknown_context_tier: '无法确认上下文档位',
}

export const failureNames: Record<string, string> = {
  rate_limit: '限额', timeout: '超时', cancelled: '已取消', canceled: '已取消',
}

export function requestStatus(item: RequestItem) {
  if (item.failure_kind && failureNames[item.failure_kind]) {
    return { text: failureNames[item.failure_kind]!, tone: item.outcome === 'canceled' ? 'muted' : 'danger' }
  }
  switch (item.outcome) {
    case 'success': case 'completed': return { text: '已完成', tone: 'success' }
    case 'failed': return { text: '失败', tone: 'danger' }
    case 'canceled': case 'cancelled': return { text: '已取消', tone: 'muted' }
    default: return { text: '结果未知', tone: 'muted' }
  }
}
